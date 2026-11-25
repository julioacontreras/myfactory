//! Proveedor con respuestas guionizadas, para las pruebas de los servicios.

use std::collections::VecDeque;
use std::sync::Mutex;

use crate::types::{Block, LlmError, Message, Request, Response, Role, StopReason, Usage};

/// Devuelve las respuestas en orden y guarda las peticiones recibidas.
#[derive(Default)]
pub struct Scripted {
    responses: Mutex<VecDeque<Result<Response, LlmError>>>,
    pub requests: Mutex<Vec<Request>>,
}

impl Scripted {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, r: Response) -> &Self {
        self.responses.lock().unwrap().push_back(Ok(r));
        self
    }

    pub fn push_err(&self, e: LlmError) -> &Self {
        self.responses.lock().unwrap().push_back(Err(e));
        self
    }

    pub fn remaining(&self) -> usize {
        self.responses.lock().unwrap().len()
    }
}

/// Respuesta de texto (fin de turno).
pub fn text(model: &str, t: &str, cost_micros: u64) -> Response {
    response(
        model,
        StopReason::EndTurn,
        vec![Block::Text(t.into())],
        cost_micros,
    )
}

/// Respuesta que pide herramientas: `(id, nombre, entrada)`.
pub fn tool_calls(
    model: &str,
    calls: &[(&str, &str, serde_json::Value)],
    cost_micros: u64,
) -> Response {
    response(
        model,
        StopReason::ToolUse,
        calls
            .iter()
            .map(|(id, name, input)| Block::ToolUse {
                id: (*id).into(),
                name: (*name).into(),
                input: input.clone(),
            })
            .collect(),
        cost_micros,
    )
}

pub fn response(model: &str, stop: StopReason, content: Vec<Block>, cost_micros: u64) -> Response {
    Response {
        model: model.into(),
        stop_reason: stop,
        usage: Usage {
            input_tokens: 100,
            output_tokens: 10,
            cost_micros_usd: cost_micros,
            ..Default::default()
        },
        message: Message {
            role: Role::Assistant,
            content: content.clone(),
        },
        stats: Default::default(),
        content,
    }
}

#[tonic::async_trait]
impl crate::LlmProvider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    async fn complete(&self, request: &Request) -> Result<Response, LlmError> {
        self.requests.lock().unwrap().push(request.clone());
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err(LlmError::InvalidRequest("guion agotado".into())))
    }
}
