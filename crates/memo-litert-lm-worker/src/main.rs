use std::ffi::{c_char, c_void, CString};
use std::path::PathBuf;

use libloading::Library;
use memo_litert_bridge::{
    read_frame, write_frame, WorkerRequest, WorkerResponse, PROTOCOL_VERSION,
};
use serde_json::json;

type Status = i32;
type Engine = c_void;
type EngineSettings = c_void;
type Conversation = c_void;
type ConversationConfig = c_void;
type OptionalArgs = c_void;
type JsonResponse = c_void;

macro_rules! fns {
    ($($name:ident: ($($arg:ty),*) -> $ret:ty),* $(,)?) => {
        struct Api {
            #[allow(dead_code)]
            lib: Library,
            $($name: unsafe extern "C" fn($($arg),*) -> $ret,)*
        }
        impl Api {
            unsafe fn load(path: &std::path::Path) -> Result<Self, String> {
                let lib = Library::new(path).map_err(|e| format!("load {}: {e}", path.display()))?;
                $(let $name = *lib.get::<unsafe extern "C" fn($($arg),*) -> $ret>(concat!("litert_lm_", stringify!($name)).as_bytes()).map_err(|e| format!("missing litert_lm_{}: {e}", stringify!($name)))?;)*
                Ok(Self { lib, $($name),* })
            }
        }
    }
}

fns! {
    get_last_error_message: () -> *const c_char,
    engine_settings_create: (*const c_char, *const c_char, *const c_char, *const c_char, *mut *mut EngineSettings) -> Status,
    engine_settings_set_num_threads: (*mut EngineSettings, i32) -> Status,
    engine_settings_set_max_num_tokens: (*mut EngineSettings, i32) -> Status,
    engine_settings_delete: (*mut EngineSettings) -> (),
    engine_create: (*const EngineSettings, *mut *mut Engine) -> Status,
    engine_delete: (*mut Engine) -> (),
    conversation_config_create: (*mut *mut ConversationConfig) -> Status,
    conversation_config_set_system_message: (*mut ConversationConfig, *const c_char) -> Status,
    conversation_config_set_enable_constrained_decoding: (*mut ConversationConfig, bool) -> Status,
    conversation_config_set_constraint_provider: (*mut ConversationConfig, i32) -> Status,
    conversation_config_delete: (*mut ConversationConfig) -> (),
    conversation_create: (*mut Engine, *mut ConversationConfig, *mut *mut Conversation) -> Status,
    conversation_delete: (*mut Conversation) -> (),
    conversation_optional_args_create: (*mut *mut OptionalArgs) -> Status,
    conversation_optional_args_set_max_output_tokens: (*mut OptionalArgs, i32) -> Status,
    conversation_optional_args_set_constraint: (*mut OptionalArgs, i32, *const c_char) -> Status,
    conversation_optional_args_delete: (*mut OptionalArgs) -> (),
    conversation_send_message: (*mut Conversation, *const c_char, *const c_char, *const OptionalArgs, *mut *mut JsonResponse) -> Status,
    json_response_get_string: (*const JsonResponse, *mut *const c_char) -> Status,
    json_response_delete: (*mut JsonResponse) -> (),
}

struct Loaded {
    engine: *mut Engine,
    backend: String,
    model_path: String,
}

fn error(api: &Api, prefix: &str, status: Status) -> String {
    unsafe {
        let ptr = (api.get_last_error_message)();
        let detail = if ptr.is_null() {
            "unknown LiteRT-LM error".into()
        } else {
            std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
        };
        format!("{prefix} failed ({status}): {detail}")
    }
}

fn check(api: &Api, status: Status, prefix: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(error(api, prefix, status))
    }
}

fn cstring(value: &str) -> Result<CString, String> {
    CString::new(value).map_err(|_| "text contains an interior NUL byte".to_string())
}

fn library_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("MEMO_LITERT_LM_LIBRARY") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Ok(path);
        }
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("worker has no parent directory")?;
    #[cfg(target_os = "windows")]
    let names = [
        "litert-lm-runtime",
        "litert-lm-runtime.exe",
        "litert-lm.dll",
        "liblitert-lm.dll",
    ];
    #[cfg(target_os = "macos")]
    let names = ["litert-lm-runtime", "liblitert-lm.dylib"];
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let names = ["litert-lm-runtime", "liblitert-lm.so"];
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            "LiteRT-LM runtime library not found beside worker or MEMO_LITERT_LM_LIBRARY".into()
        })
}

fn extract_text(value: &serde_json::Value) -> String {
    if let Some(text) = value.get("content").and_then(|v| v.as_str()) {
        return text.to_string();
    }
    if let Some(items) = value.get("content").and_then(|v| v.as_array()) {
        return items
            .iter()
            .filter_map(|item| item.get("text").and_then(|v| v.as_str()))
            .collect::<Vec<_>>()
            .join("");
    }
    if let Some(message) = value.get("message") {
        return extract_text(message);
    }
    if let Some(text) = value.get("text").and_then(|v| v.as_str()) {
        return text.to_string();
    }
    String::new()
}

fn load(
    api: &Api,
    model_path: &str,
    backend: Option<String>,
    max_seq_len: Option<u32>,
) -> Result<Loaded, String> {
    unsafe {
        let model = cstring(model_path)?;
        let backend_name = backend.unwrap_or_else(|| "cpu".into());
        let backend_c = cstring(&backend_name)?;
        let mut settings = std::ptr::null_mut();
        check(
            api,
            (api.engine_settings_create)(
                model.as_ptr(),
                backend_c.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                &mut settings,
            ),
            "create engine settings",
        )?;
        let threads = std::env::var("MEMO_LITERT_THREADS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(4);
        let _ = (api.engine_settings_set_num_threads)(settings, threads);
        let _ =
            (api.engine_settings_set_max_num_tokens)(settings, max_seq_len.unwrap_or(8192) as i32);
        let mut engine = std::ptr::null_mut();
        let result = check(
            api,
            (api.engine_create)(settings, &mut engine),
            "create LiteRT-LM engine",
        );
        (api.engine_settings_delete)(settings);
        result?;
        Ok(Loaded {
            engine,
            backend: backend_name,
            model_path: model_path.into(),
        })
    }
}

fn generate(
    api: &Api,
    loaded: &Loaded,
    system: &str,
    user: &str,
    max_tokens: u32,
    schema: Option<&str>,
) -> Result<String, String> {
    unsafe {
        let mut config = std::ptr::null_mut();
        check(
            api,
            (api.conversation_config_create)(&mut config),
            "create conversation config",
        )?;
        let system_c = cstring(system)?;
        check(
            api,
            (api.conversation_config_set_system_message)(config, system_c.as_ptr()),
            "set system message",
        )?;
        check(
            api,
            (api.conversation_config_set_enable_constrained_decoding)(config, schema.is_some()),
            "configure constrained decoding",
        )?;
        check(
            api,
            (api.conversation_config_set_constraint_provider)(config, 1),
            "configure constraint provider",
        )?;
        let mut conversation = std::ptr::null_mut();
        let result = check(
            api,
            (api.conversation_create)(loaded.engine, config, &mut conversation),
            "create conversation",
        );
        (api.conversation_config_delete)(config);
        result?;

        let mut args = std::ptr::null_mut();
        check(
            api,
            (api.conversation_optional_args_create)(&mut args),
            "create generation options",
        )?;
        check(
            api,
            (api.conversation_optional_args_set_max_output_tokens)(args, max_tokens as i32),
            "set output token limit",
        )?;
        let schema_c = schema.map(cstring).transpose()?;
        if let Some(schema_c) = &schema_c {
            check(
                api,
                (api.conversation_optional_args_set_constraint)(args, 2, schema_c.as_ptr()),
                "set JSON schema constraint",
            )?;
        }
        let message = cstring(&json!({"role":"user","content":user}).to_string())?;
        let empty_context = cstring("{}")?;
        let mut response = std::ptr::null_mut();
        let send_result = check(
            api,
            (api.conversation_send_message)(
                conversation,
                message.as_ptr(),
                empty_context.as_ptr(),
                args,
                &mut response,
            ),
            "generate response",
        );
        (api.conversation_optional_args_delete)(args);
        if let Err(err) = send_result {
            (api.conversation_delete)(conversation);
            return Err(err);
        }
        let mut text_ptr = std::ptr::null();
        let text_result = check(
            api,
            (api.json_response_get_string)(response, &mut text_ptr),
            "read response",
        );
        let raw = if text_result.is_ok() && !text_ptr.is_null() {
            std::ffi::CStr::from_ptr(text_ptr)
                .to_string_lossy()
                .into_owned()
        } else {
            String::new()
        };
        (api.json_response_delete)(response);
        (api.conversation_delete)(conversation);
        text_result?;
        let parsed = serde_json::from_str::<serde_json::Value>(&raw).ok();
        Ok(parsed
            .as_ref()
            .map(extract_text)
            .filter(|text| !text.is_empty())
            .unwrap_or(raw))
    }
}

fn main() {
    let api = match library_path().and_then(|path| unsafe { Api::load(&path) }) {
        Ok(api) => api,
        Err(err) => {
            let payload = serde_json::to_vec(&WorkerResponse::Error {
                id: None,
                message: err,
            })
            .unwrap();
            let _ = write_frame(&mut std::io::stdout(), &payload);
            return;
        }
    };
    let mut loaded: Option<Loaded> = None;
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut output = std::io::stdout();
    while let Ok(Some(payload)) = read_frame(&mut input) {
        let envelope: Result<memo_litert_bridge::RequestEnvelope, _> =
            serde_json::from_slice(&payload);
        let Ok(envelope) = envelope else { continue };
        let id = envelope.id;
        let response = match envelope.request {
            WorkerRequest::Hello { .. } => WorkerResponse::Ready {
                protocol_version: PROTOCOL_VERSION,
                backend: loaded.as_ref().map(|l| l.backend.clone()),
                model: loaded.as_ref().map(|l| l.model_path.clone()),
            },
            WorkerRequest::Ping => WorkerResponse::Pong,
            WorkerRequest::Shutdown => break,
            WorkerRequest::Load {
                model_path,
                backend,
                max_seq_len,
            } => match load(&api, &model_path, backend, max_seq_len) {
                Ok(new_loaded) => {
                    if let Some(old) = loaded.take() {
                        unsafe { (api.engine_delete)(old.engine) };
                    }
                    let backend = new_loaded.backend.clone();
                    let model = new_loaded.model_path.clone();
                    loaded = Some(new_loaded);
                    WorkerResponse::Ready {
                        protocol_version: PROTOCOL_VERSION,
                        backend: Some(backend),
                        model: Some(model),
                    }
                }
                Err(message) => WorkerResponse::Error {
                    id: Some(id),
                    message,
                },
            },
            WorkerRequest::Generate {
                system,
                user,
                max_output_tokens,
                grammar,
                ..
            } => {
                let Some(current) = loaded.as_ref() else {
                    let payload = serde_json::to_vec(&WorkerResponse::Error {
                        id: Some(id),
                        message: "model is not loaded".into(),
                    })
                    .unwrap();
                    let _ = write_frame(&mut output, &payload);
                    continue;
                };
                match generate(
                    &api,
                    current,
                    &system,
                    &user,
                    max_output_tokens,
                    grammar.as_deref(),
                ) {
                    Ok(text) => WorkerResponse::Result { id, text },
                    Err(message) => WorkerResponse::Error {
                        id: Some(id),
                        message,
                    },
                }
            }
            WorkerRequest::Embed { .. } => WorkerResponse::Error {
                id: Some(id),
                message: "LiteRT-LM embeddings are not wired in this worker yet".into(),
            },
        };
        if let Ok(payload) = serde_json::to_vec(&response) {
            let _ = write_frame(&mut output, &payload);
        }
    }
    if let Some(old) = loaded.take() {
        unsafe { (api.engine_delete)(old.engine) };
    }
}
