use super::super::Model;
use super::super::resolve::tests::PYTHON_SERVER;
use super::{Cluster, ClusterError};

const WORKERS: &[&str] = &["worker-1", "worker-2"];

#[test]
fn scopes_join_into_one_cluster() {
    let other = PYTHON_SERVER
        .replace("\"dev\"", "\"prod\"")
        .replace("hello.dev.python-server", "hello.prod.python-server");
    let models = [
        Model::parse(PYTHON_SERVER).unwrap(),
        Model::parse(&other).unwrap(),
    ];
    let cluster = Cluster::new(&models, WORKERS).unwrap();
    assert_eq!(cluster.models.len(), 2);
}

#[test]
fn a_scope_appears_once() {
    let models = [
        Model::parse(PYTHON_SERVER).unwrap(),
        Model::parse(PYTHON_SERVER).unwrap(),
    ];
    let err = Cluster::new(&models, WORKERS).unwrap_err();
    assert!(matches!(err, ClusterError::RepeatedScope(_)));
    assert_eq!(err.to_string(), "scope python-server/dev appears twice");
}

#[test]
fn workers_must_be_in_the_inventory() {
    let models = [Model::parse(PYTHON_SERVER).unwrap()];
    let err = Cluster::new(&models, &["worker-2"]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "vm hello.dev.python-server: worker worker-1 is not in the inventory"
    );
}
