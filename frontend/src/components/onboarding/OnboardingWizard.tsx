"use client";

import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ArrowRight,
  AudioLines,
  Check,
  Download,
  Headphones,
  Loader2,
  Mic,
  MonitorSpeaker,
  ShieldCheck,
  Sparkles,
} from "lucide-react";

import { Button } from "@/components/ui/Button";
import { Dialog } from "@/components/ui/Dialog";
import { Pill } from "@/components/ui/Pill";
import { ProgressBar } from "@/components/ui/ProgressBar";
import { useModelDownloadProgress } from "@/hooks/use-host-event";
import { DEMO_MODELS } from "@/lib/demo-data";
import { formatBytes } from "@/lib/format";
import {
  downloadModel,
  getAudioCapabilities,
  listCaptureTargets,
  listMeetings,
  listModels,
  microphonePermission,
  probeMicrophone,
  requestMicrophonePermission,
  requestSystemAudioAccess,
  type AudioCapabilitiesRecord,
  type CaptureTargetsResponseRecord,
  type MicrophoneProbeOutcomeRecord,
  type ModelArtifactRecord,
  type ModelHubResponse,
} from "@/lib/host";
import { LEGACY_SYNTHESIS_MODEL_IDS } from "@/lib/legacy-models";
import { formatHostError, isTauri } from "@/lib/tauri";
import { cn } from "@/lib/utils";
import { useWorkspaceStore } from "@/stores/workspace";

const COMPLETED_KEY = "usememo.onboarding.completed.v1";
const STEPS = ["Welcome", "Audio", "Transcription", "AI", "Ready"] as const;

type SetupModel = {
  artifact: ModelArtifactRecord;
  installed: boolean;
  bytes: number;
  cleanupOnly?: boolean;
};

function artifactBytes(artifact: ModelArtifactRecord) {
  return artifact.files.reduce((sum, file) => sum + file.sizeBytes, 0);
}

function demoEntries(): SetupModel[] {
  return DEMO_MODELS.map((model) => ({
    artifact: {
      id: model.id,
      role: model.role.includes("Speech") ? "asr" : "slm",
      repo: model.repo,
      files: model.files,
      description: model.description,
      minRamGb: model.minRamGb,
      recommended: model.recommended,
      accelerator: model.accelerator,
    } as ModelArtifactRecord,
    installed: model.status === "installed",
    cleanupOnly: LEGACY_SYNTHESIS_MODEL_IDS.has(model.id),
    bytes: model.files.reduce((sum, file) => sum + file.sizeBytes, 0),
  }));
}

function modelName(id: string) {
  switch (id) {
    case "whisper-small":
      return "Whisper Small";
    case "whisper-large-v3-turbo":
      return "Whisper Large Turbo";
    case "parakeet-unified-en":
      return "Parakeet English";
    case "qwen3.5-4b":
      return "Qwen 3.5";
    case "gemma-4-e2b-litert":
      return "Gemma 4 LiteRT";
    case "gemma-4-e4b-litert":
      return "Gemma 4 E4B LiteRT";
    case "gemma-4-e4b-it":
      return "Gemma 4";
    default:
      return id;
  }
}

function modelNote(id: string) {
  switch (id) {
    case "whisper-small":
      return "Multilingual and light enough for most computers.";
    case "whisper-large-v3-turbo":
      return "Best accuracy for difficult audio; larger download.";
    case "parakeet-unified-en":
      return "Fastest English transcription with punctuation.";
    case "qwen3.5-4b":
      return "Fast summaries and transcript chat on everyday hardware.";
    case "gemma-4-e2b-litert":
      return "Efficient high-quality summaries with lower CPU use.";
    case "gemma-4-e4b-litert":
      return "Higher-quality LiteRT reasoning for complex meetings.";
    case "gemma-4-e4b-it":
      return "Higher-quality reasoning for complex meetings.";
    default:
      return "Local model artifact.";
  }
}

function StatusIcon({ ok, pending }: { ok: boolean; pending?: boolean }) {
  if (pending)
    return <Loader2 className="size-4 animate-spin text-accent-primary" aria-hidden="true" />;
  return (
    <span
      className={cn(
        "flex size-6 items-center justify-center rounded-full border",
        ok
          ? "border-accent-primary/35 bg-accent-primary/15 text-accent-primary"
          : "border-[var(--glass-border-strong)] bg-[var(--glass-surface-subtle)] text-text-muted",
      )}
    >
      <Check className="size-3.5" aria-hidden="true" />
    </span>
  );
}

export function OnboardingWizard() {
  const open = useWorkspaceStore((state) => state.onboardingOpen);
  const openOnboarding = useWorkspaceStore((state) => state.openOnboarding);
  const closeOnboarding = useWorkspaceStore((state) => state.closeOnboarding);
  const openNewRecording = useWorkspaceStore((state) => state.openNewRecording);
  const pushToast = useWorkspaceStore((state) => state.pushToast);
  const setSelectedAsrModel = useWorkspaceStore((state) => state.setSelectedAsrModel);
  const setSelectedModel = useWorkspaceStore((state) => state.setSelectedModel);
  const selectedMicrophone = useWorkspaceStore((state) => state.selectedMicrophone);
  const setSelectedMicrophone = useWorkspaceStore((state) => state.setSelectedMicrophone);

  const [step, setStep] = useState(0);
  const [capabilities, setCapabilities] = useState<AudioCapabilitiesRecord | null>(null);
  const [targets, setTargets] = useState<CaptureTargetsResponseRecord | null>(null);
  const [micState, setMicState] = useState<
    "unknown" | "granted" | "denied" | "prompt" | "unsupported"
  >("unknown");
  const [hub, setHub] = useState<ModelHubResponse | null>(null);
  const [selectedAsr, setSelectedAsr] = useState("parakeet-unified-en");
  const [selectedSlm, setSelectedSlm] = useState("gemma-4-e2b-litert");
  const [downloadId, setDownloadId] = useState<string | null>(null);
  const [progress, setProgress] = useState<Record<string, number>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [micProbe, setMicProbe] = useState<MicrophoneProbeOutcomeRecord | null>(null);

  const refresh = useCallback(async () => {
    if (!isTauri()) return;
    const [caps, models, mic, captureTargets] = await Promise.all([
      getAudioCapabilities(),
      listModels(),
      microphonePermission(),
      listCaptureTargets(),
    ]);
    if (caps) setCapabilities(caps);
    if (models) setHub(models);
    if (mic) setMicState(mic);
    if (captureTargets) setTargets(captureTargets);
  }, []);

  useEffect(() => {
    if (typeof window === "undefined") return;
    if (window.localStorage.getItem(COMPLETED_KEY) === "1") return;
    let cancelled = false;
    void (async () => {
      const meetings = isTauri() ? await listMeetings() : [];
      if (cancelled) return;
      if (meetings?.length) {
        window.localStorage.setItem(COMPLETED_KEY, "1");
      } else {
        openOnboarding();
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [openOnboarding]);

  useEffect(() => {
    if (!open) return;
    void refresh();
  }, [open, refresh]);

  useModelDownloadProgress((payload) => {
    setProgress((current) => ({ ...current, [payload.artifactId]: payload.percent }));
    if (payload.phase === "complete") {
      setDownloadId((current) => (current === payload.artifactId ? null : current));
      void refresh();
    }
  }, open);

  const complete = useCallback(() => {
    setSelectedAsrModel(selectedAsr);
    setSelectedModel(selectedSlm);
    window.localStorage.setItem(COMPLETED_KEY, "1");
    closeOnboarding();
  }, [closeOnboarding, selectedAsr, selectedSlm, setSelectedAsrModel, setSelectedModel]);

  const asrModels = useMemo<SetupModel[]>(() => {
    const order = ["parakeet-unified-en", "whisper-small", "whisper-large-v3-turbo"];
    return (hub?.models ?? demoEntries())
      .filter((entry) => entry.artifact.role === "asr" || entry.artifact.role === "fallback_asr")
      .map((entry) => ({
        artifact: entry.artifact,
        installed: entry.installed,
        cleanupOnly: Boolean(entry.cleanupOnly),
        bytes: artifactBytes(entry.artifact),
      }))
      .sort((a, b) => order.indexOf(a.artifact.id) - order.indexOf(b.artifact.id));
  }, [hub]);

  const slmModels = useMemo<SetupModel[]>(() => {
    const order = ["gemma-4-e2b-litert", "gemma-4-e4b-litert", "qwen3.5-4b", "gemma-4-e4b-it"];
    return (hub?.models ?? demoEntries())
      .filter(
        (entry) =>
          (entry.artifact.role === "slm" || entry.artifact.role === "pro_slm") &&
          !entry.cleanupOnly,
      )
      .map((entry) => ({
        artifact: entry.artifact,
        installed: entry.installed,
        bytes: artifactBytes(entry.artifact),
      }))
      .sort((a, b) => order.indexOf(a.artifact.id) - order.indexOf(b.artifact.id));
  }, [hub]);

  useEffect(() => {
    if (asrModels.length && !asrModels.some((m) => m.artifact.id === selectedAsr)) {
      setSelectedAsr(
        asrModels.find((m) => m.artifact.recommended)?.artifact.id ?? asrModels[0].artifact.id,
      );
    }
    if (slmModels.length && !slmModels.some((m) => m.artifact.id === selectedSlm)) {
      setSelectedSlm(
        slmModels.find((m) => m.artifact.recommended)?.artifact.id ?? slmModels[0].artifact.id,
      );
    }
  }, [asrModels, selectedAsr, slmModels, selectedSlm]);

  const selectedAsrModel = asrModels.find((m) => m.artifact.id === selectedAsr) ?? null;
  const selectedSlmModel = slmModels.find((m) => m.artifact.id === selectedSlm) ?? null;
  const asrReady = Boolean(selectedAsrModel?.installed);
  const slmReady = Boolean(selectedSlmModel?.installed);
  const systemReady = Boolean(
    capabilities?.systemAudio &&
    (!capabilities.systemAudioPermissionRequired || capabilities.systemAudioPermissionGranted),
  );

  const requestMic = async () => {
    setBusy("mic");
    try {
      const status = await requestMicrophonePermission();
      setMicState(status ?? "denied");
      if (status === "granted")
        pushToast("Microphone ready", "You can change it later in recording settings.", "success");
    } catch (error) {
      pushToast("Microphone permission failed", formatHostError(error), "danger");
    } finally {
      setBusy(null);
    }
  };

  const testMicrophone = async () => {
    if (!isTauri()) return;
    setBusy("probe");
    setMicProbe(null);
    try {
      const outcome = await probeMicrophone(selectedMicrophone || null);
      if (!outcome) return;
      setMicProbe(outcome);
      if (outcome.silent) {
        pushToast(
          "No voice detected",
          "Try speaking closer to the microphone or choose another input before recording.",
          "accent",
        );
      } else {
        pushToast("Microphone signal detected", outcome.deviceName, "success");
      }
    } catch (error) {
      pushToast("Microphone test failed", formatHostError(error), "danger");
    } finally {
      setBusy(null);
    }
  };

  const requestSystem = async () => {
    setBusy("system");
    try {
      await requestSystemAudioAccess();
      await refresh();
      pushToast(
        "System audio checked",
        "Microphone recording remains available either way.",
        "accent",
      );
    } catch (error) {
      pushToast("System audio permission failed", formatHostError(error), "danger");
    } finally {
      setBusy(null);
    }
  };

  const installModel = async (item: SetupModel) => {
    if (downloadId) return;
    const id = item.artifact.id;
    setDownloadId(id);
    setProgress((current) => ({ ...current, [id]: 1 }));
    try {
      await downloadModel(id);
      await refresh();
      pushToast(
        `${modelName(id)} installed`,
        `${formatBytes(item.bytes)} verified locally.`,
        "success",
      );
    } catch (error) {
      pushToast(`${modelName(id)} download failed`, formatHostError(error), "danger");
    } finally {
      setDownloadId(null);
    }
  };

  const chooseAsr = (id: string) => {
    setSelectedAsr(id);
    setSelectedAsrModel(id);
  };

  const chooseSlm = (id: string) => {
    setSelectedSlm(id);
    setSelectedModel(id);
  };

  const next = () => setStep((current) => Math.min(STEPS.length - 1, current + 1));
  const back = () => setStep((current) => Math.max(0, current - 1));

  const modelCards = (items: SetupModel[], selected: string, choose: (id: string) => void) => (
    <div className="grid gap-3">
      {items.map((item) => {
        const id = item.artifact.id;
        const active = selected === id;
        const downloading = downloadId === id;
        return (
          <div
            key={id}
            role="button"
            tabIndex={0}
            aria-pressed={active}
            onClick={() => choose(id)}
            onKeyDown={(event) => {
              if (event.target !== event.currentTarget) return;
              if (event.key === "Enter" || event.key === " ") {
                event.preventDefault();
                choose(id);
              }
            }}
            className={cn(
              "rounded-2xl border p-4 text-left transition-all duration-150 hover:-translate-y-px",
              active
                ? "border-accent-primary/45 bg-accent-primary/10 shadow-[0_16px_34px_-24px_color-mix(in_oklab,var(--brand-accent-primary)_65%,transparent)]"
                : "border-[var(--glass-border)] bg-[var(--glass-surface-subtle)] hover:border-text-muted/30",
            )}
          >
            <div className="flex items-start justify-between gap-3">
              <div>
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-sm font-semibold text-text-primary">{modelName(id)}</span>
                  {item.artifact.recommended && <Pill tone="accent">Recommended</Pill>}
                  {item.installed && (
                    <Pill tone="success" icon={<Check className="size-2.5" />}>
                      Installed
                    </Pill>
                  )}
                </div>
                <p className="mt-1 text-xs leading-5 text-text-muted">{modelNote(id)}</p>
              </div>
              <span className="tabular shrink-0 text-xs text-text-muted">
                {formatBytes(item.bytes)}
              </span>
            </div>
            {downloading && (
              <div className="mt-3">
                <ProgressBar
                  value={progress[id] ?? 1}
                  size="xs"
                  tone="accent"
                  label={`${modelName(id)} download`}
                />
              </div>
            )}
            {active && !item.installed && (
              <div className="mt-3" onClick={(event) => event.stopPropagation()}>
                <Button
                  size="sm"
                  variant="primary"
                  leading={
                    downloading ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : (
                      <Download className="size-3.5" />
                    )
                  }
                  disabled={Boolean(downloadId)}
                  onClick={() => void installModel(item)}
                >
                  {downloading ? "Downloading…" : "Download now"}
                </Button>
              </div>
            )}
          </div>
        );
      })}
    </div>
  );

  const body = [
    <div key="welcome" className="space-y-5">
      <div className="rounded-[24px] border border-accent-primary/20 bg-[radial-gradient(120%_160%_at_0%_0%,color-mix(in_oklab,var(--brand-accent-primary)_16%,transparent),transparent)] p-5">
        <div className="flex size-12 items-center justify-center rounded-2xl bg-accent-primary/15 text-accent-primary">
          <ShieldCheck className="size-6" aria-hidden="true" />
        </div>
        <h3 className="mt-4 text-xl font-semibold tracking-[-0.03em] text-text-primary">
          Set up private meeting recording
        </h3>
        <p className="mt-2 max-w-xl text-sm leading-6 text-text-muted">
          UseMemo records, transcribes, summarizes, and answers questions locally. This setup checks
          audio access and lets you choose models before your first recording.
        </p>
      </div>
      <div className="grid gap-3 sm:grid-cols-3">
        {[
          [Mic, "Record"],
          [AudioLines, "Transcribe"],
          [Sparkles, "Ask"],
        ].map(([Icon, label]) => (
          <div key={label as string} className="glass-subtle rounded-2xl p-4">
            <Icon className="size-5 text-accent-primary" aria-hidden="true" />
            <div className="mt-2 text-sm font-medium text-text-primary">{label as string}</div>
          </div>
        ))}
      </div>
    </div>,

    <div key="audio" className="space-y-4">
      {[
        {
          icon: Mic,
          title: "Microphone",
          copy: "Required for every recording. Your voice stays on this device.",
          ok: micState === "granted" || (!isTauri() && capabilities === null),
          action: (
            <Button
              size="sm"
              variant="primary"
              disabled={busy === "mic"}
              onClick={() => void requestMic()}
            >
              {busy === "mic" ? "Checking…" : "Allow microphone"}
            </Button>
          ),
        },
        {
          icon: MonitorSpeaker,
          title: "System audio",
          copy: capabilities?.systemAudioPermissionRequired
            ? "Recommended for hearing the other person on macOS. Requires Screen Recording permission."
            : "Recommended for hearing the other person where the platform supports loopback capture.",
          ok: systemReady,
          action:
            capabilities?.systemAudioPermissionRequired && !systemReady ? (
              <Button
                size="sm"
                variant="secondary"
                disabled={busy === "system"}
                onClick={() => void requestSystem()}
              >
                {busy === "system" ? "Opening…" : "Enable system audio"}
              </Button>
            ) : null,
        },
      ].map((item) => (
        <div
          key={item.title}
          className="flex items-start gap-4 rounded-2xl border border-[var(--glass-border)] bg-[var(--glass-surface-subtle)] p-4"
        >
          <span className="flex size-11 shrink-0 items-center justify-center rounded-2xl bg-accent-primary/12 text-accent-primary">
            <item.icon className="size-5" aria-hidden="true" />
          </span>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <h3 className="text-sm font-semibold text-text-primary">{item.title}</h3>
              <StatusIcon ok={item.ok} />
            </div>
            <p className="mt-1 text-xs leading-5 text-text-muted">{item.copy}</p>
          </div>
          {item.action}
        </div>
      ))}
      {isTauri() && (
        <div className="rounded-2xl border border-[var(--glass-border)] bg-[var(--glass-surface-subtle)] p-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="min-w-0 flex-1">
              <h3 className="text-sm font-semibold text-text-primary">Microphone signal</h3>
              <p className="mt-1 text-xs leading-5 text-text-muted">
                Speak normally for three seconds. The test discards every sample.
              </p>
              <select
                aria-label="Microphone input device"
                value={selectedMicrophone}
                onChange={(event) => {
                  setSelectedMicrophone(event.target.value);
                  setMicProbe(null);
                }}
                className="glass-input mt-2 h-8 w-full max-w-sm px-2.5 text-xs text-text-primary outline-none focus:border-accent-primary/50"
              >
                <option value="">System default microphone</option>
                {targets?.microphones
                  .filter((mic) => mic.id !== "default")
                  .map((mic) => (
                    <option key={mic.id} value={mic.id}>
                      {mic.label}
                    </option>
                  ))}
              </select>
            </div>
            <Button
              size="sm"
              variant="secondary"
              disabled={busy === "probe"}
              onClick={() => void testMicrophone()}
            >
              {busy === "probe" ? "Listening…" : "Test microphone"}
            </Button>
          </div>
          {micProbe && (
            <div
              className={cn(
                "mt-3 rounded-xl px-3 py-2 text-xs leading-5",
                micProbe.silent
                  ? "bg-amber-500/10 text-amber-700 dark:text-amber-300"
                  : "bg-accent-primary/10 text-text-primary",
              )}
            >
              {micProbe.silent
                ? `No voice detected on ${micProbe.deviceName}. Check the input source or move closer.`
                : `Sound detected on ${micProbe.deviceName}. Your microphone is ready.`}
            </div>
          )}
        </div>
      )}
      <p className="rounded-xl bg-accent-secondary/10 px-3 py-2 text-xs leading-5 text-text-muted">
        You can continue without system audio; microphone-only recording still works.
      </p>
    </div>,

    <div key="asr" className="space-y-4">
      <p className="text-sm leading-6 text-text-muted">
        Choose how speech becomes text. Downloads are verified locally and can be finished later
        from Models.
      </p>
      {modelCards(asrModels, selectedAsr, chooseAsr)}
    </div>,

    <div key="slm" className="space-y-4">
      <p className="text-sm leading-6 text-text-muted">
        Choose the local AI used for summaries and transcript chat. The lightweight option is the
        safest default.
      </p>
      {modelCards(slmModels, selectedSlm, chooseSlm)}
    </div>,

    <div key="ready" className="space-y-4">
      <div className="rounded-[24px] border border-accent-primary/20 bg-accent-primary/8 p-5">
        <h3 className="text-xl font-semibold tracking-[-0.03em] text-text-primary">
          You're ready to record
        </h3>
        <p className="mt-2 text-sm leading-6 text-text-muted">
          Start now, or finish setup and download larger AI models later. UseMemo will warn before
          transcription if a selected model is missing.
        </p>
      </div>
      <div className="space-y-3">
        {[
          [
            "Microphone access",
            micState === "granted" || !isTauri(),
            micState === "unknown" ? "Not checked" : micState,
          ],
          ["System audio", systemReady, systemReady ? "Ready" : "Optional"],
          ["Transcription model", asrReady, asrReady ? modelName(selectedAsr) : "Download later"],
          ["AI model", slmReady, slmReady ? modelName(selectedSlm) : "Download later"],
        ].map(([label, ok, detail]) => (
          <div
            key={label as string}
            className="flex items-center justify-between rounded-2xl border border-[var(--glass-border)] px-4 py-3"
          >
            <div className="flex items-center gap-3">
              <StatusIcon ok={Boolean(ok)} />
              <span className="text-sm font-medium text-text-primary">{label as string}</span>
            </div>
            <span className="text-xs capitalize text-text-muted">{detail as string}</span>
          </div>
        ))}
      </div>
    </div>,
  ];

  return (
    <Dialog
      open={open}
      onOpenChange={(nextOpen) => (nextOpen ? openOnboarding() : complete())}
      title="Set up UseMemo"
      description="Set up audio, transcription, and local AI."
      size="xl"
      footer={
        <>
          <div
            className="flex items-center gap-2"
            aria-label={`Step ${step + 1} of ${STEPS.length}`}
          >
            {STEPS.map((label, index) => (
              <button
                key={label}
                type="button"
                aria-label={`Go to ${label}`}
                onClick={() => setStep(index)}
                className={cn(
                  "h-1.5 rounded-full transition-all",
                  index === step
                    ? "w-8 bg-accent-primary"
                    : "w-3 bg-text-muted/25 hover:bg-text-muted/45",
                )}
              />
            ))}
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Button variant="ghost" size="sm" onClick={complete}>
              Skip setup
            </Button>
            {step > 0 && (
              <Button variant="secondary" size="sm" onClick={back}>
                Back
              </Button>
            )}
            {step < STEPS.length - 1 ? (
              <Button
                variant="primary"
                size="sm"
                trailing={<ArrowRight className="size-3.5" />}
                onClick={next}
              >
                Continue
              </Button>
            ) : (
              <>
                <Button variant="secondary" size="sm" onClick={complete}>
                  Finish
                </Button>
                <Button
                  variant="primary"
                  size="sm"
                  leading={<Mic className="size-3.5" />}
                  onClick={() => {
                    complete();
                    openNewRecording();
                  }}
                >
                  Start first recording
                </Button>
              </>
            )}
          </div>
        </>
      }
    >
      <div className="mb-4 flex items-center justify-between gap-3">
        <div>
          <div className="text-xs font-medium uppercase tracking-[0.14em] text-text-muted">
            {STEPS[step]}
          </div>
          <div className="mt-1 text-sm text-text-muted">
            Step {step + 1} of {STEPS.length}
          </div>
        </div>
        <Pill tone="accent" icon={<Headphones className="size-3" />}>
          Local-first
        </Pill>
      </div>
      {body[step]}
    </Dialog>
  );
}
