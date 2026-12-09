// Genera los clientes y servidores gRPC a partir de proto/.
// Usa el protoc incluido en protoc-bin-vendored para no depender del host
// (también dentro de las imágenes de Docker).

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let protoc = protoc_bin_vendored::protoc_bin_path()?;
    // SAFETY: build.rs es de un solo hilo; nadie más lee el entorno a la vez.
    unsafe { std::env::set_var("PROTOC", protoc) };

    let proto_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../proto");
    let protos = [
        proto_root.join("myfactory/memory/v1/memory.proto"),
        proto_root.join("myfactory/tracking/v1/tracking.proto"),
        proto_root.join("myfactory/analyzer/v1/analyzer.proto"),
        proto_root.join("myfactory/code/v1/code.proto"),
        proto_root.join("myfactory/ship/v1/ship.proto"),
        proto_root.join("myfactory/ticket/v1/ticket.proto"),
        proto_root.join("myfactory/logs/v1/logs.proto"),
        proto_root.join("myfactory/validation/v1/validation.proto"),
        proto_root.join("myfactory/distill/v1/distill.proto"),
    ];

    tonic_prost_build::configure()
        .build_server(true)
        .build_client(true)
        .compile_protos(&protos, std::slice::from_ref(&proto_root))?;

    println!("cargo:rerun-if-changed={}", proto_root.display());
    Ok(())
}
