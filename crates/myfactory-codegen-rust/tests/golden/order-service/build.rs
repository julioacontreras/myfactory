// Generado por myfactory-codegen. Si lo editas, borra esta línea para que no se vuelva a generar.
// Compila el contrato gRPC con el protoc incluido (en el contenedor de build no hay protoc).
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // SAFETY: build.rs es de un solo hilo.
    unsafe { std::env::set_var("PROTOC", protoc_bin_vendored::protoc_bin_path()?) };
    let include = protoc_bin_vendored::include_path()?;
    tonic_prost_build::configure().compile_protos(
        &[std::path::PathBuf::from("proto/order_service.proto")],
        &[std::path::PathBuf::from("proto"), include],
    )?;
    println!("cargo:rerun-if-changed=proto");
    Ok(())
}
