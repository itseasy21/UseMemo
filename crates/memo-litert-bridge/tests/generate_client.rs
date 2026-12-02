use memo_litert_bridge::WorkerClient;

#[tokio::test]
async fn qwen_generation_starts_with_visible_answer_when_provided() {
    let (Ok(worker), Ok(model)) = (
        std::env::var("MEMO_LITERT_WORKER"),
        std::env::var("MEMO_TEST_QWEN_MODEL"),
    ) else {
        eprintln!("skipping real generation client test: worker or model path is not set");
        return;
    };
    let mut client = WorkerClient::spawn(worker, &[]).await.unwrap();
    client.hello().await.unwrap();
    client
        .load_model(model, Some("cpu".into()), Some(2_048))
        .await
        .unwrap();
    let mut streamed = String::new();
    let text = client
        .generate(
            "You answer only using the supplied meeting transcript. Be concise.",
            "Transcript: Alex said the project deadline is Friday and he will send the pricing proposal tomorrow morning.\nQuestion: What will Alex send, and when?",
            0.1,
            0.9,
            40,
            128,
            |delta| streamed.push_str(delta),
        )
        .await
        .unwrap();
    assert!(
        !text.contains("<think>"),
        "reasoning scratchpad leaked: {text}"
    );
    assert!(!streamed.contains("<think>"));
    assert!(text.to_ascii_lowercase().contains("pricing proposal"));
    client.shutdown().await.unwrap();
}
