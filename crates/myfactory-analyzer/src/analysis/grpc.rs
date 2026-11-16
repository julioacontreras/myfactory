//! Clientes gRPC en el código: a qué servicio llama cada fichero.
//!
//! Por expresiones regulares, como los endpoints: un cliente se crea casi
//! igual en cada lenguaje (`XServiceGrpc.newBlockingStub`, `NewXClient`,
//! `XStub(channel)`, `new XClient(...)`, `XClient::connect`). Solo cuenta en
//! ficheros que usan gRPC (importan su librería), para no confundirlo con
//! cualquier `Client`.

use std::sync::LazyLock;

use regex::Regex;

/// Un cliente gRPC: en qué línea y de qué servicio (`PaymentService`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrpcClient {
    pub line: usize,
    pub service: String,
}

struct Pattern {
    /// El fichero usa gRPC.
    uses: &'static [&'static str],
    re: Regex,
}

static PATTERNS: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
    let p = |uses: &'static [&'static str], re: &str| Pattern {
        uses,
        re: Regex::new(re).expect("regex válida"),
    };
    vec![
        // Java / Kotlin: OrderServiceGrpc.newBlockingStub(channel)
        p(
            &["io.grpc"],
            r"\b(\w+)Grpc\.new(?:Blocking|Future)?Stub\s*\(",
        ),
        // Go: pb.NewOrderServiceClient(conn)
        p(&["google.golang.org/grpc"], r"\bNew(\w+)Client\s*\("),
        // Python: order_pb2_grpc.OrderServiceStub(channel)
        p(&["import grpc", "from grpc"], r"\b(\w+)Stub\s*\("),
        // C#: new Orders.OrderServiceClient(channel)
        p(
            &["Grpc.Net", "Grpc.Core"],
            r"new\s+(?:\w+\.)*(\w+)Client\s*\(",
        ),
        // PHP: new \Orders\OrderServiceClient($host, ...)
        p(&["Grpc\\"], r"new\s+\\?(?:\w+\\)*(\w+)Client\s*\("),
        // Rust (tonic): OrderServiceClient::connect(addr)
        p(&["tonic"], r"\b(\w+)Client::(?:connect|new)\s*\("),
        // JS/TS (@grpc/grpc-js): new proto.orders.OrderService(addr, credentials)
        p(
            &["@grpc/grpc-js", "'grpc'", "\"grpc\""],
            r"new\s+(?:[\w$]+\.)+(\w+Service)\s*\(",
        ),
    ]
});

/// Los clientes gRPC de un fichero, sin repetir el mismo servicio en la
/// misma línea.
pub fn find(text: &str) -> Vec<GrpcClient> {
    let mut out: Vec<GrpcClient> = Vec::new();
    for p in PATTERNS.iter() {
        if !p.uses.iter().any(|u| text.contains(u)) {
            continue;
        }
        for c in p.re.captures_iter(text) {
            let m = c.get(0).expect("captura");
            let service = c[1].trim_end_matches("Grpc").to_owned();
            if service.is_empty() {
                continue;
            }
            let line = text[..m.start()].matches('\n').count() + 1;
            if !out.iter().any(|x| x.line == line && x.service == service) {
                out.push(GrpcClient { line, service });
            }
        }
    }
    out.sort_by_key(|c| c.line);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn services(text: &str) -> Vec<String> {
        find(text).into_iter().map(|c| c.service).collect()
    }

    #[test]
    fn clients_by_language() {
        assert_eq!(
            services(
                "import io.grpc.ManagedChannel;\nvar s = OrderServiceGrpc.newBlockingStub(ch);"
            ),
            ["OrderService"]
        );
        assert_eq!(
            services("import \"google.golang.org/grpc\"\nc := pb.NewPaymentServiceClient(conn)"),
            ["PaymentService"]
        );
        assert_eq!(
            services("import grpc\nstub = orders_pb2_grpc.OrderServiceStub(channel)"),
            ["OrderService"]
        );
        assert_eq!(
            services(
                "use tonic::transport::Channel;\nlet c = PedidosServiceClient::connect(addr).await?;"
            ),
            ["PedidosService"]
        );
        assert_eq!(
            services(
                "import * as grpc from '@grpc/grpc-js';\nconst c = new proto.orders.OrderService(addr, creds);"
            ),
            ["OrderService"]
        );
        // Sin la librería de gRPC, un `Client` cualquiera no cuenta.
        assert!(services("const c = new HttpClient(url);\nc := NewStoreClient(x)").is_empty());
    }
}
