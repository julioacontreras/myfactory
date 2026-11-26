//! Tipos de los ficheros de `<módulo>/rules/` (formato `rules/v1`).
//!
//! Son la fuente de verdad: el JSON Schema de `schemas/rules/v1/` se genera
//! a partir de ellos (ver [`crate::schema`]). Todos rechazan campos
//! desconocidos, así nadie cuela un campo `code` o `snippet`.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Versión del formato. Va en el campo `version` de cada fichero.
pub const VERSION: &str = "rules/v1";

/// Origen de un elemento en `legacy/`. Solo apunta: nunca copia el código.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    /// Fichero del repositorio, dentro de `legacy/`.
    pub file: String,
    /// Línea, empezando en 1.
    pub line: u32,
    /// Id del hecho (`facts/v1`) del que sale, si lo hay (`branch:412`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fact: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

/// Estado de un elemento extraído.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Extraído con confianza alta.
    Extracted,
    /// Extraído con confianza media o baja: lo tiene que revisar una persona.
    NeedsReview,
    /// Escrito o corregido por una persona. Puede no tener `trace`.
    Edited,
}

/// Tipo neutral de un atributo o de un campo de una operación.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    String,
    Integer,
    /// Número decimal exacto (importes).
    Decimal,
    Boolean,
    Date,
    Datetime,
    /// Uno de `values`.
    Enum,
    /// Otro término del vocabulario (`ref`).
    Ref,
}

/// Atributo de un término, o campo de la entrada o la salida de una operación.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attribute {
    /// snake_case.
    pub id: String,
    /// Nombre para la persona.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub value_type: ValueType,
    #[serde(default)]
    pub required: bool,
    /// Lista de valores: solo con `many: true`.
    #[serde(default)]
    pub many: bool,
    /// Valores posibles: solo con `type: enum`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    /// Término al que apunta: solo con `type: ref`.
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Columna de la que sale en la base de datos del legacy (la tabla es la
    /// de su término). Solo en el vocabulario.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    /// Secreto (un hash de contraseña, una sal, una semilla de doble
    /// factor): se guarda y lo usa el servicio, pero no sale en el contrato
    /// (`.proto`) ni lo ve quien lo llama. Solo en el vocabulario.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
}

/// Término del dominio (SBVR): una entidad con sus atributos. Las relaciones
/// son los atributos de tipo `ref`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Term {
    /// snake_case. Es el identificador que usan las expresiones.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub attributes: Vec<Attribute>,
    /// Tabla de la que sale en la base de datos del legacy
    /// (`public.auth_users`), si el módulo tiene tablas en un reparto aprobado.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table: Option<String>,
    /// Origen en `legacy/`. Vacío solo si `status` es `edited`.
    #[serde(default)]
    pub trace: Vec<Trace>,
    pub confidence: Confidence,
    pub status: Status,
}

/// `vocabulary.json`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Vocabulary {
    pub version: String,
    pub terms: Vec<Term>,
}

/// El atributo que identifica a un término: el generador lo rellena al
/// crear (`create`), es la clave por defecto de `save` y `delete`, y la
/// migración lo copia de la clave primaria legacy.
pub const ID_ATTRIBUTE: &str = "id";

impl Attribute {
    /// El atributo `id` (texto, obligatorio), con la columna legacy de la
    /// que sale (su clave primaria), si la hay.
    pub fn id(column: Option<String>) -> Self {
        Self {
            id: ID_ATTRIBUTE.to_owned(),
            name: Some("Identificador".to_owned()),
            value_type: ValueType::String,
            required: true,
            many: false,
            values: Vec::new(),
            reference: None,
            description: None,
            column,
            secret: false,
        }
    }
}

impl Term {
    pub fn has_id(&self) -> bool {
        self.attributes.iter().any(|a| a.id == ID_ATTRIBUTE)
    }

    /// Pone el atributo `id` el primero si el término no lo tiene. Dice si
    /// lo ha puesto.
    pub fn ensure_id(&mut self, column: Option<String>) -> bool {
        if self.has_id() {
            return false;
        }
        self.attributes.insert(0, Attribute::id(column));
        true
    }
}

/// Tipo de regla, según SBVR.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    /// Qué es algo. Sin condición obligatoria.
    Definition,
    /// Cómo se calcula un valor: `target` = `value`.
    Derivation,
    /// Debe cumplirse `condition`.
    Obligation,
    /// No puede darse `condition`.
    Prohibition,
    /// Se permite algo solo si se cumple `condition`.
    Permission,
}

/// Regla de negocio (SBVR).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// `R-001`.
    pub id: String,
    pub kind: RuleKind,
    /// Enunciado en español para la persona.
    pub statement: String,
    /// Expresión FEEL (subconjunto) que debe cumplirse, o que está prohibida.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// En una derivación: el atributo que se calcula (`order.total`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// En una derivación: la expresión FEEL que lo calcula.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Términos y atributos que usa (`order`, `order.total`).
    #[serde(default)]
    pub terms: Vec<String>,
    /// Operaciones que la aplican.
    #[serde(default)]
    pub applies_to: Vec<String>,
    /// Origen en `legacy/`. Vacío solo si `status` es `edited`.
    #[serde(default)]
    pub trace: Vec<Trace>,
    pub confidence: Confidence,
    pub status: Status,
}

/// `rules.json`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub version: String,
    pub rules: Vec<Rule>,
}

/// Política de acierto de una tabla de decisión (DMN).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HitPolicy {
    /// Como mucho una fila encaja: las filas no se solapan.
    Unique,
    /// Gana la primera fila que encaja.
    First,
    /// Pueden encajar varias, pero con las mismas salidas.
    Any,
    /// Se devuelven las salidas de todas las filas que encajan.
    Collect,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DecisionInput {
    /// snake_case.
    pub id: String,
    /// Expresión FEEL sobre el vocabulario (`order.total`).
    pub expression: String,
    #[serde(rename = "type")]
    pub value_type: ValueType,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DecisionOutput {
    /// snake_case.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub value_type: ValueType,
    /// Valores posibles: solo con `type: enum`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
}

/// Fila de una tabla de decisión.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DecisionRow {
    /// Un test unario FEEL por entrada (`-`, `< 100`, `[1..10]`, `"gold", "vip"`).
    pub inputs: Vec<String>,
    /// Una expresión FEEL por salida.
    pub outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Tabla de decisión (DMN).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    /// `D-001`.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub hit_policy: HitPolicy,
    pub inputs: Vec<DecisionInput>,
    pub outputs: Vec<DecisionOutput>,
    pub rows: Vec<DecisionRow>,
    #[serde(default)]
    pub applies_to: Vec<String>,
    /// Origen en `legacy/`. Vacío solo si `status` es `edited`.
    #[serde(default)]
    pub trace: Vec<Trace>,
    pub confidence: Confidence,
    pub status: Status,
}

/// `decisions.json`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Decisions {
    pub version: String,
    pub decisions: Vec<Decision>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    /// Cambia el estado.
    Command,
    /// Solo lee.
    Query,
    /// Algo que ha pasado y otros pueden escuchar.
    Event,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Exposure {
    /// La expone un módulo `api` (REST).
    Public,
    /// La expone un módulo `service` (gRPC).
    Internal,
}

/// Error de negocio que puede devolver una operación.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OperationError {
    /// SCREAMING_SNAKE_CASE (`ORDER_BELOW_MINIMUM`).
    pub id: String,
    pub description: String,
    /// Reglas cuyo incumplimiento lo produce.
    #[serde(default)]
    pub rules: Vec<String>,
    /// Código HTTP con el que lo devuelve la API (400-499). En un módulo
    /// migrado, el del legacy, para que sus clientes no cambien. Sin él, se
    /// deduce del id (`*_NOT_FOUND` → 404, `FORBIDDEN` → 403…; si no, 422).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

/// Contrato de una operación.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    /// PascalCase (`ConfirmOrder`).
    pub id: String,
    pub kind: OperationKind,
    pub description: String,
    pub exposure: Exposure,
    #[serde(default)]
    pub input: Vec<Attribute>,
    #[serde(default)]
    pub output: Vec<Attribute>,
    #[serde(default)]
    pub errors: Vec<OperationError>,
    #[serde(default)]
    pub rules: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<String>,
    /// Términos que lee.
    #[serde(default)]
    pub reads: Vec<String>,
    /// Términos que escribe.
    #[serde(default)]
    pub writes: Vec<String>,
    /// Ruta HTTP de una operación pública (módulo `api`). En un módulo migrado
    /// es la del endpoint del legacy (así sus clientes no cambian). Sin ella,
    /// `POST /<operación>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpRoute>,
    /// Qué hace, paso a paso. Con flujo, el código de la operación se genera
    /// sin LLM (salvo sus pasos `call`). Vacío: la escribe el programador.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flow: Vec<FlowStep>,
    /// Origen en `legacy/`. Vacío solo si `status` es `edited`.
    #[serde(default)]
    pub trace: Vec<Trace>,
    pub confidence: Confidence,
    pub status: Status,
}

/// Método y ruta de una operación pública.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HttpRoute {
    pub method: HttpMethod,
    /// Empieza por `/`; los parámetros entre llaves son campos de `input`
    /// (`/orders/{order_id}/confirm`).
    pub path: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl HttpMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
            HttpMethod::Patch => "PATCH",
            HttpMethod::Delete => "DELETE",
        }
    }

    /// Sin cuerpo: la entrada va en la ruta y en la query.
    pub fn has_body(self) -> bool {
        !matches!(self, HttpMethod::Get | HttpMethod::Delete)
    }
}

/// Paso del flujo de una operación.
///
/// Las expresiones son FEEL sobre las variables del flujo: `input` (la
/// petición, con los campos de `input`) y las que crean los pasos con `as`
/// (`order.total`, `input.order_id`). Los errores son ids de `errors` de la
/// operación.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub enum FlowStep {
    /// Carga una entidad de su término: por su clave (`key`), la primera que
    /// cumple `where` (atributo → valor) o, sin ninguna de las dos, la única
    /// (configuración; si no hay, la de por defecto). Si no la encuentra y
    /// hay `error`, la operación termina con ese error; si no, queda nula.
    Load {
        #[serde(rename = "as")]
        var: String,
        term: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, rename = "where", skip_serializing_if = "BTreeMap::is_empty")]
        filter: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Todas las entidades de un término que cumplen `where`.
    List {
        #[serde(rename = "as")]
        var: String,
        term: String,
        #[serde(default, rename = "where", skip_serializing_if = "BTreeMap::is_empty")]
        filter: BTreeMap<String, String>,
    },
    /// Una entidad nueva con esos valores (atributo → expresión). Si el
    /// término tiene un atributo `id` y no se da, se genera.
    Create {
        #[serde(rename = "as")]
        var: String,
        term: String,
        #[serde(default)]
        values: BTreeMap<String, String>,
    },
    /// Comprueba una regla; si no se cumple, termina con `error`. `with`
    /// dice qué variable es cada término de la regla (por defecto, la que se
    /// llama como el término).
    Check {
        rule: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        with: BTreeMap<String, String>,
        error: String,
    },
    /// Termina con `error` si se cumple la condición `when`.
    Fail { when: String, error: String },
    /// Calcula el atributo que deriva una regla de derivación.
    Derive {
        rule: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        with: BTreeMap<String, String>,
    },
    /// Evalúa una tabla de decisión; su resultado queda en `as` (sus salidas
    /// son los atributos: `discount.discount_rate`). Si ninguna fila se
    /// cumple y hay `error`, termina con él.
    Decide {
        decision: String,
        #[serde(rename = "as")]
        var: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        with: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Da un valor a un atributo de una variable (`order.status`).
    Set { target: String, value: String },
    /// Añade un elemento a un atributo que es una lista (`order.lines`): una
    /// variable entera si es una lista de `ref`, o un valor.
    Append { target: String, value: String },
    /// Guarda una variable en el repositorio de su término, con su clave
    /// (`key`; por defecto, su atributo `id`).
    Save {
        var: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Borra una variable del repositorio de su término.
    Delete {
        var: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Algo que no se puede decir con reglas (cifrar, firmar un token,
    /// llamar a otro sistema): una función con este nombre (snake_case) que
    /// escribe el programador. Puede leer y cambiar las variables, dejar lo
    /// que produce en `as` (con los campos de `outputs`) y terminar con uno
    /// de `errors`.
    Call {
        name: String,
        description: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        errors: Vec<String>,
        /// Variable donde deja lo que produce (`tokens`), con sus campos en
        /// `outputs` (`tokens.access_token`).
        #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
        var: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        outputs: Vec<Attribute>,
    },
    /// La respuesta: campo de `output` → expresión. Un campo que no está
    /// toma la variable que se llama igual. Es el último paso.
    Return {
        #[serde(default)]
        values: BTreeMap<String, String>,
    },
}

/// `operations.json`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Operations {
    pub version: String,
    pub operations: Vec<Operation>,
    /// Lo que el módulo usa de fuera: operaciones de otros módulos del
    /// proyecto, servicios internos que aún no existen y sistemas externos.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<Dependency>,
}

/// Algo de fuera que usa el módulo (sale de las llamadas del legacy).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    /// snake_case (`payment_service`).
    pub id: String,
    pub kind: DependencyKind,
    /// A qué llama el legacy: una URL, un servicio gRPC, una cola...
    pub target: String,
    /// Cómo: `http`, `grpc`, `queue`, `mail`...
    pub via: String,
    /// Módulo del proyecto (con `kind: module`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// Su operación, si se sabe (`ConfirmOrder`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// Operaciones de este módulo que la usan.
    #[serde(default)]
    pub used_by: Vec<String>,
    pub description: String,
    #[serde(default)]
    pub trace: Vec<Trace>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DependencyKind {
    /// Un módulo del proyecto (se llama por gRPC).
    Module,
    /// Un servicio interno que aún no existe: queda pendiente (un stub hasta
    /// que exista).
    Pending,
    /// Un sistema de fuera (pagos, correo, una API pública).
    External,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScreenField {
    /// snake_case.
    pub id: String,
    pub label: String,
    /// Atributo del vocabulario que muestra o edita (`order.total`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term: Option<String>,
    /// Reglas que valida.
    #[serde(default)]
    pub rules: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScreenAction {
    /// snake_case.
    pub id: String,
    pub label: String,
    /// Operación que llama. Si es de otro módulo: `<módulo>/<Operación>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// Pantalla a la que lleva.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigates_to: Option<String>,
}

/// Pantalla de un módulo `frontend`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Screen {
    /// snake_case.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub fields: Vec<ScreenField>,
    #[serde(default)]
    pub actions: Vec<ScreenAction>,
    /// Origen en `legacy/`. Vacío solo si `status` es `edited`.
    #[serde(default)]
    pub trace: Vec<Trace>,
    pub confidence: Confidence,
    pub status: Status,
}

/// `screens.json`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Screens {
    pub version: String,
    pub screens: Vec<Screen>,
}

/// `scenarios.json`: recorridos de prueba con estado de un módulo `api`, que
/// el Verifier ejecuta en la fase `stack` (cada módulo con su base de datos,
/// como en el compose de Ship). Los escribe la persona; no los usa el
/// generador.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Scenarios {
    pub version: String,
    pub scenarios: Vec<Scenario>,
}

/// `endpoints.json`: qué endpoints de un módulo `api` se implementan. Lo
/// escribe la persona en el paso Plan. Una operación pública que no está en
/// la lista no se implementa: ni ruta, ni esqueleto, ni casos del Verifier.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Endpoints {
    pub version: String,
    pub endpoints: Vec<EndpointChoice>,
}

/// La elección de un endpoint: el id de su operación y su estado.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EndpointChoice {
    /// Id de la operación en `operations.json`.
    pub operation: String,
    pub status: EndpointStatus,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EndpointStatus {
    /// Se implementa.
    Selected,
    /// Se ha descartado a propósito.
    Excluded,
}

impl Endpoints {
    /// Una selección con estos ids (los demás no aparecen).
    pub fn with_selected<'a>(ids: impl IntoIterator<Item = &'a str>) -> Self {
        let mut seen = std::collections::BTreeSet::new();
        Endpoints {
            version: VERSION.to_owned(),
            endpoints: ids
                .into_iter()
                .filter(|id| seen.insert(*id))
                .map(|id| EndpointChoice {
                    operation: id.to_owned(),
                    status: EndpointStatus::Selected,
                })
                .collect(),
        }
    }

    /// Ids de las operaciones seleccionadas.
    pub fn selected(&self) -> std::collections::BTreeSet<&str> {
        self.endpoints
            .iter()
            .filter(|e| e.status == EndpointStatus::Selected)
            .map(|e| e.operation.as_str())
            .collect()
    }
}

/// Un recorrido: pasos en orden; el primero que falla corta el resto.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// snake_case (`registro_y_login`).
    pub id: String,
    pub description: String,
    pub steps: Vec<ScenarioStep>,
}

/// Un paso: una llamada a una operación del módulo o una sentencia SQL en la
/// base de datos de un módulo del proyecto (para preparar datos que no se
/// pueden crear por la API, como activar una cuenta sin su correo).
///
/// En los textos, `{{uniq}}` es un valor único de la validación y
/// `{{<captura>}}` lo que capturó un paso anterior.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ScenarioStep {
    /// `POST /auth/login` (método y ruta, con los parámetros ya puestos) o el
    /// id de la operación (`Login`), que va a su ruta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Cuerpo JSON de la llamada.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<StepExpect>,
    /// Valores de la respuesta para los pasos siguientes: nombre → ruta
    /// (`$.session.access_token`). En un paso `sql`, de la primera fila
    /// (`$.<columna>`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub capture: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<SqlStep>,
}

/// Lo que se espera de una llamada. Sin `expect`: un código 2xx.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct StepExpect {
    /// Código HTTP exacto.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// El `reason` del error de negocio (`INVALID_CREDENTIALS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Rutas que tienen que venir en la respuesta y no ser nulas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub has: Vec<String>,
}

/// SQL en la base de datos de un módulo (la de su compose de Ship).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SqlStep {
    /// El módulo dueño de la base de datos (`auth`).
    pub module: String,
    /// Con parámetros `$1`, `$2`... (`UPDATE auth."user" SET is_active = true WHERE email = $1`).
    pub query: String,
    /// Valores de los parámetros, como texto.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}
