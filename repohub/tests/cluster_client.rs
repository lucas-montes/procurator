//! The cluster client against a real (embedded) control plane.

use std::net::{SocketAddr, TcpListener};

use repohub::ClusterClient;
use repohub::adapters::cluster::ClusterError;

/// A port nothing listens on right now.
fn free_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .unwrap()
}

#[tokio::test]
async fn reads_status_and_history_over_capnp() {
    let addr = free_addr();
    let database = std::env::temp_dir().join(format!(
        "repohub-cp-client-{}-{}.db",
        std::process::id(),
        addr.port()
    ));
    let config: control_plane::config::Config = toml::from_str(&format!(
        "hostname = \"cp\"\naddr = \"{addr}\"\nstate_log_interval_millis = 10000\nmetrics_pull_interval_millis = 15000\ndevices = []\ndevices_poll_interval_millis = 60000\nincident_after_millis = 60000\n\n[metrics]\ndatabase = \"{}\"\n\
         [[metrics.retention]]\nresolution_secs = 60\nkeep_secs = 600\n\n\
         [[workers]]\nid = \"w1\"\nlabels = []\n",
        database.display()
    ))
    .unwrap();
    // Why nothing is published: publishing realises the file from a cache.
    control_plane::start(&config).unwrap();

    let client = ClusterClient::spawn(addr, Vec::new()).unwrap();
    let cluster = client.status().await.unwrap();
    assert_eq!(cluster.deployments(), []);
    assert_eq!(cluster.workers().len(), 1);
    assert_eq!(cluster.workers()[0].id(), "w1");
    assert!(!cluster.workers()[0].healthy());
    assert!(cluster.vms().is_empty(), "{:?}", cluster.vms());
    assert_eq!(
        client.generations(10).await.unwrap(),
        [] as [repohub::adapters::cluster::GenerationRecord; 0]
    );
    match client.deployment("app", "dev", 1).await {
        Err(ClusterError::Refused(message)) => assert!(message.contains("no [deployments]")),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert!(
        client.events(0, 10).await.unwrap().is_empty(),
        "{:?}",
        client.events(0, 10).await.unwrap()
    );
    assert!(
        client.worker_series("w1", 0).await.unwrap().is_empty(),
        "{:?}",
        client.worker_series("w1", 0).await.unwrap()
    );
    assert!(
        client.vm_series("w1", "web", 0).await.unwrap().is_empty(),
        "{:?}",
        client.vm_series("w1", "web", 0).await.unwrap()
    );
    assert_eq!(
        client.request_series("w1", "web", 0).await.unwrap(),
        [] as [repohub::adapters::cluster::RequestPoint; 0]
    );
    match client.logs("w1", "web", 0, 10).await {
        Err(ClusterError::UnknownWorker(worker)) => assert_eq!(worker, "w1"),
        other => panic!("expected an unknown worker, got {other:?}"),
    }
    let _ = std::fs::remove_file(database);
}

#[tokio::test]
async fn an_absent_cluster_is_unreachable_not_fatal() {
    let client =
        ClusterClient::spawn(free_addr(), vec![(String::from("w1"), free_addr())]).unwrap();
    for _ in 0..2 {
        match client.status().await {
            Err(ClusterError::Unreachable(_)) => {}
            other => panic!("expected unreachable, got {other:?}"),
        }
        match client.logs("w1", "web", 0, 10).await {
            Err(ClusterError::Unreachable(_)) => {}
            other => panic!("expected unreachable, got {other:?}"),
        }
    }
}
