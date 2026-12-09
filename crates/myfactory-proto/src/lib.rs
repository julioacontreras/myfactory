//! Tipos, clientes y servidores gRPC generados a partir de `proto/`.

pub mod memory {
    pub mod v1 {
        tonic::include_proto!("myfactory.memory.v1");
    }
}

pub mod tracking {
    pub mod v1 {
        tonic::include_proto!("myfactory.tracking.v1");
    }
}

pub mod analyzer {
    pub mod v1 {
        tonic::include_proto!("myfactory.analyzer.v1");
    }
}

pub mod code {
    pub mod v1 {
        tonic::include_proto!("myfactory.code.v1");
    }
}

pub mod ship {
    pub mod v1 {
        tonic::include_proto!("myfactory.ship.v1");
    }
}

pub mod ticket {
    pub mod v1 {
        tonic::include_proto!("myfactory.ticket.v1");
    }
}

pub mod logs {
    pub mod v1 {
        tonic::include_proto!("myfactory.logs.v1");
    }
}

pub mod validation {
    pub mod v1 {
        tonic::include_proto!("myfactory.validation.v1");
    }
}

pub mod distill {
    pub mod v1 {
        tonic::include_proto!("myfactory.distill.v1");
    }
}
