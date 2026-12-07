//! The cluster client against a real (embedded) control plane.

use std::net::{SocketAddr, TcpListener};

use control_plane::{DesiredVm, VmImage};
use repohub::ClusterClient;
use repohub::adapters::cluster::ClusterError;

/// A port nothing listens on right now.
fn free_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .unwrap()
}

fn image() -> VmImage<'static> {
    VmImage::new(
        "/nix/store/k/vmlinux",
        "/nix/store/i/initrd",
        "init=/nix/store/t/init",
        "/nix/store/d/nixos.img",
    )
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
        "hostname = \"cp\"\naddr = \"{addr}\"\nstate_log_interval_millis = 10000\n\n[metrics]\ndatabase = \"{}\"\n\
         [[metrics.retention]]\nresolution_secs = 60\nkeep_secs = 600\n\n\
         [[workers]]\nid = \"w1\"\nlabels = []\n",
        database.display()
    ))
    .unwrap();
    let publisher = control_plane::start(&config).unwrap();
    let vms = vec![DesiredVm::new("web", "w1", &image()).unwrap()];
    publisher
        .deploy("lucas/app", 7, "abc", "/nix/store/x-release", vms)
        .await
        .unwrap();

    let client = ClusterClient::spawn(addr, Vec::new()).unwrap();
    let cluster = client.status().await.unwrap();
    assert_eq!(cluster.generation(), 1);
    assert_eq!(cluster.commit(), "abc");
    assert_eq!(cluster.intent(), "/nix/store/x-release");
    assert_eq!(cluster.origin(), Some(("lucas/app", 7)));
    assert_eq!(cluster.workers().len(), 1);
    assert_eq!(cluster.workers()[0].id(), "w1");
    assert!(!cluster.workers()[0].healthy());
    let [vm] = cluster.vms() else {
        panic!("one vm expected: {:?}", cluster.vms())
    };
    assert_eq!(
        (vm.id(), vm.worker(), vm.status()),
        ("web", "w1", "pending")
    );
    assert!(vm.desired());

    // The recorder writes off the node's loop; give it a moment.
    let mut generations = Vec::new();
    for _ in 0..50 {
        generations = client.generations(10).await.unwrap();
        if !generations.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(generations.len(), 1);
    assert_eq!(generations[0].origin(), Some(("lucas/app", 7)));
    assert_eq!(generations[0].commit(), "abc");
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
