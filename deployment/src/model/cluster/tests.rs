use super::super::Model;
use super::super::resolve::tests::PYTHON_SERVER;
use super::{Ceiling, Cluster, ClusterError, Worker};

pub fn workers() -> [Worker<'static>; 2] {
    let ceiling = Ceiling::new(4, 4096);
    [
        Worker::new("worker-1", ceiling),
        Worker::new("worker-2", ceiling),
    ]
}

#[test]
fn scopes_join_into_one_cluster() {
    let other = PYTHON_SERVER
        .replace("\"dev\"", "\"prod\"")
        .replace("hello.dev.python-server", "hello.prod.python-server");
    let models = [
        Model::parse(PYTHON_SERVER).unwrap(),
        Model::parse(&other).unwrap(),
    ];
    let workers = workers();
    let cluster = Cluster::new(&models, &workers).unwrap();
    assert_eq!(cluster.models.len(), 2);
}

#[test]
fn a_scope_appears_once() {
    let models = [
        Model::parse(PYTHON_SERVER).unwrap(),
        Model::parse(PYTHON_SERVER).unwrap(),
    ];
    let workers = workers();
    let err = Cluster::new(&models, &workers).unwrap_err();
    assert!(matches!(err, ClusterError::RepeatedScope(_)));
    assert_eq!(err.to_string(), "scope python-server/dev appears twice");
}

#[test]
fn workers_must_be_in_the_inventory() {
    let models = [Model::parse(PYTHON_SERVER).unwrap()];
    let workers = [Worker::new("worker-2", Ceiling::new(4, 4096))];
    let cluster = Cluster::new(&models, &workers).unwrap();
    let held = cluster.held_for(models[0].scope()).unwrap();
    assert_eq!(
        held.to_string(),
        "vm hello.dev.python-server: worker worker-1 is not in the inventory"
    );
}
