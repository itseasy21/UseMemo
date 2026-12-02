use memo_litert_bridge::WorkerClient;

#[tokio::test]
async fn embedding_roundtrip_with_real_worker_when_provided() {
    let (Ok(worker), Ok(model)) = (
        std::env::var("MEMO_LITERT_WORKER"),
        std::env::var("MEMO_TEST_E5_MODEL"),
    ) else {
        eprintln!("skipping real embedding client test: worker or model path is not set");
        return;
    };
    let mut client = WorkerClient::spawn(worker, &[]).await.unwrap();
    client.hello().await.unwrap();
    client
        .load_model(model, Some("cpu".into()), Some(512))
        .await
        .unwrap();
    let embeddings = client
        .embed(vec!["passage: a pricing decision".into()])
        .await
        .unwrap();
    assert_eq!(embeddings.len(), 1);
    assert_eq!(embeddings[0].len(), 384);
    client.shutdown().await.unwrap();
}
