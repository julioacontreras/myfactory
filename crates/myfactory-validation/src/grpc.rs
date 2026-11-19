//! Cliente gRPC dinámico: compila el `.proto` del módulo en tiempo de
//! ejecución (protox) y envía mensajes armados desde JSON (prost-reflect),
//! sin código generado para cada contrato.

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, MessageDescriptor};
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::codegen::http::uri::PathAndQuery;
use tonic::transport::{Channel, Endpoint};
use tonic::{Status, metadata::MetadataValue};

/// Compila los `.proto` con sus carpetas de importación (las de Google van
/// incluidas en protox).
pub fn compile(
    files: &[impl AsRef<Path>],
    includes: &[impl AsRef<Path>],
) -> anyhow::Result<DescriptorPool> {
    let fds = protox::compile(files, includes).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(DescriptorPool::from_file_descriptor_set(fds)?)
}

#[derive(Clone)]
struct DynCodec {
    response: MessageDescriptor,
}

struct DynEncoder;
struct DynDecoder(MessageDescriptor);

impl Encoder for DynEncoder {
    type Item = DynamicMessage;
    type Error = Status;
    fn encode(&mut self, item: DynamicMessage, dst: &mut EncodeBuf<'_>) -> Result<(), Status> {
        item.encode(dst)
            .map_err(|e| Status::internal(format!("no se pudo codificar: {e}")))
    }
}

impl Decoder for DynDecoder {
    type Item = DynamicMessage;
    type Error = Status;
    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<DynamicMessage>, Status> {
        DynamicMessage::decode(self.0.clone(), src)
            .map(Some)
            .map_err(|e| Status::internal(format!("respuesta que no encaja con el .proto: {e}")))
    }
}

impl Codec for DynCodec {
    type Encode = DynamicMessage;
    type Decode = DynamicMessage;
    type Encoder = DynEncoder;
    type Decoder = DynDecoder;
    fn encoder(&mut self) -> DynEncoder {
        DynEncoder
    }
    fn decoder(&mut self) -> DynDecoder {
        DynDecoder(self.response.clone())
    }
}

pub async fn connect(addr: &str, timeout: Duration) -> anyhow::Result<Channel> {
    Ok(Endpoint::from_shared(format!("http://{addr}"))?
        .connect_timeout(timeout)
        .timeout(timeout)
        .connect()
        .await?)
}

/// Respuesta de una llamada: el mensaje en JSON o el error.
pub type CallResult = Result<serde_json::Value, Status>;

/// Llama a `service/method` con `body` (JSON con los nombres del .proto).
/// `Err` fuera de `CallResult`: no se pudo ni armar la petición (el caso no
/// encaja con el contrato).
pub async fn call(
    pool: &DescriptorPool,
    channel: Channel,
    service: &str,
    method: &str,
    body: &serde_json::Value,
    tracking_id: &str,
) -> anyhow::Result<CallResult> {
    let svc = pool
        .get_service_by_name(service)
        .ok_or_else(|| anyhow::anyhow!("el .proto no tiene el servicio {service}"))?;
    let m = svc
        .methods()
        .find(|m| m.name() == method)
        .ok_or_else(|| anyhow::anyhow!("el .proto no tiene la rpc {method}"))?;
    let msg = DynamicMessage::deserialize(m.input(), body.clone())
        .map_err(|e| anyhow::anyhow!("la petición no encaja con {}: {e}", m.input().name()))?;
    let mut grpc = tonic::client::Grpc::new(channel);
    grpc.ready()
        .await
        .map_err(|e| anyhow::anyhow!("el servicio no está listo: {e}"))?;
    let path = PathAndQuery::from_str(&format!("/{service}/{method}"))?;
    let mut req = tonic::Request::new(msg);
    if let Ok(v) = MetadataValue::try_from(tracking_id) {
        req.metadata_mut().insert("x-tracking-id", v);
    }
    let codec = DynCodec {
        response: m.output(),
    };
    Ok(match grpc.unary(req, path, codec).await {
        Ok(resp) => {
            let msg = resp.into_inner();
            Ok(serde_json::to_value(&msg).unwrap_or(serde_json::Value::Null))
        }
        Err(s) => Err(s),
    })
}
