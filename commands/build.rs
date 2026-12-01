fn main() {
    ::capnpc::CompilerCommand::new()
        .src_prefix("schema")
        .file("schema/common.capnp")
        .file("schema/ch.capnp")
        .file("schema/master.capnp")
        .file("schema/worker.capnp")
        .file("schema/history.capnp")
        .run()
        .expect("compiling schema");
}
