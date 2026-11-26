//! Modelo de la IR: lo que necesita un generador de código, ya resuelto y
//! tipado. No depende de ningún lenguaje de destino.

use myfactory_rules::{Exposure, HitPolicy, OperationKind, RuleKind};

/// Tipo de un valor.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IrType {
    String,
    Integer,
    Decimal,
    Boolean,
    Date,
    DateTime,
    /// Duración ISO 8601 (`duration("P1D")`).
    Duration,
    /// Un enum de la IR, por su nombre (`OrderStatus`).
    Enum(String),
    /// Otro término del vocabulario, por su id (`customer`).
    Ref(String),
    List(Box<IrType>),
    /// El literal `null`.
    Null,
}

impl IrType {
    pub fn is_numeric(&self) -> bool {
        matches!(self, IrType::Integer | IrType::Decimal)
    }

    pub fn is_list(&self) -> bool {
        matches!(self, IrType::List(_))
    }

    /// Tipo de los elementos si es una lista.
    pub fn element(&self) -> Option<&IrType> {
        match self {
            IrType::List(t) => Some(t),
            _ => None,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            IrType::String => "string".into(),
            IrType::Integer => "integer".into(),
            IrType::Decimal => "decimal".into(),
            IrType::Boolean => "boolean".into(),
            IrType::Date => "date".into(),
            IrType::DateTime => "datetime".into(),
            IrType::Duration => "duration".into(),
            IrType::Enum(n) => format!("enum {n}"),
            IrType::Ref(t) => format!("ref {t}"),
            IrType::List(t) => format!("lista de {}", t.describe()),
            IrType::Null => "null".into(),
        }
    }
}

/// La IR de un módulo.
#[derive(Debug, Clone)]
pub struct Ir {
    /// Nombre del módulo (su carpeta): `order-service`.
    pub module: String,
    /// Nombre del servicio gRPC: `OrderService`.
    pub service: String,
    /// Paquete del .proto: `order_service.v1`.
    pub proto_package: String,
    pub types: Vec<TypeDef>,
    pub enums: Vec<EnumDef>,
    pub rules: Vec<RuleIr>,
    pub decisions: Vec<DecisionIr>,
    pub operations: Vec<OperationIr>,
    pub errors: Vec<ErrorDef>,
    pub cases: Vec<TestCase>,
}

impl Ir {
    pub fn type_def(&self, term: &str) -> Option<&TypeDef> {
        self.types.iter().find(|t| t.term == term)
    }

    pub fn enum_def(&self, name: &str) -> Option<&EnumDef> {
        self.enums.iter().find(|e| e.name == name)
    }
}

/// Un término del vocabulario: un struct.
#[derive(Debug, Clone)]
pub struct TypeDef {
    /// Id del término (`order_line`).
    pub term: String,
    /// Nombre del tipo (`OrderLine`).
    pub name: String,
    pub doc: String,
    pub fields: Vec<FieldDef>,
}

impl TypeDef {
    pub fn field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.name == name)
    }
}

/// Atributo de un término o campo de una operación.
#[derive(Debug, Clone)]
pub struct FieldDef {
    /// snake_case.
    pub name: String,
    pub ty: IrType,
    /// Puede faltar (`Option`). Los `ref` siempre pueden faltar.
    pub optional: bool,
    pub doc: String,
    /// Secreto: no sale en el `.proto` (al leer uno, queda por defecto).
    pub secret: bool,
}

/// Enum de un atributo (`OrderStatus`).
#[derive(Debug, Clone)]
pub struct EnumDef {
    pub name: String,
    /// Valores en snake_case.
    pub values: Vec<String>,
}

/// Literal.
#[derive(Debug, Clone, PartialEq)]
pub enum Lit {
    /// Número tal como se escribió (`12.50`).
    Number(String),
    String(String),
    Bool(bool),
    Null,
    /// Fecha o fecha y hora ISO 8601.
    Temporal(String),
}

/// Un tramo de una ruta (`order.customer.tier`).
#[derive(Debug, Clone, PartialEq)]
pub struct PathStep {
    pub attr: String,
    /// Cómo es el campo en su término.
    pub field: FieldKind,
    /// Tipo del valor de este tramo (sin tener en cuenta listas anteriores).
    pub ty: IrType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// Valor; `optional` si puede faltar.
    Scalar { optional: bool },
    /// Lista de valores (`tags`, enum `many`).
    ScalarMany,
    /// Otro término, que puede faltar.
    RefOne,
    /// Lista de otro término.
    RefMany,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicOp {
    And,
    Or,
}

/// Funciones de FEEL permitidas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Count,
    Sum,
    Min,
    Max,
    Mean,
    Abs,
    Floor,
    Ceiling,
    /// `decimal(x, escala)`: redondeo.
    Decimal,
    Today,
    Now,
    Date,
    Duration,
}

/// Expresión tipada.
#[derive(Debug, Clone, PartialEq)]
pub struct TExpr {
    pub kind: ExprKind,
    pub ty: IrType,
    /// Puede ser nulo (un atributo opcional, un `ref`...).
    pub nullable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Lit(Lit),
    /// Ruta desde un término raíz. Si algún tramo es `RefMany`, el valor es
    /// una lista.
    Path {
        root: String,
        steps: Vec<PathStep>,
    },
    Neg(Box<TExpr>),
    Not(Box<TExpr>),
    Arith(ArithOp, Box<TExpr>, Box<TExpr>),
    Compare(CmpOp, Box<TExpr>, Box<TExpr>),
    Logic(LogicOp, Box<TExpr>, Box<TExpr>),
    InList(Box<TExpr>, Vec<TExpr>),
    /// `x in order.tags`: el valor está en un atributo que es una lista.
    InAttr(Box<TExpr>, Box<TExpr>),
    InRange(Box<TExpr>, TRange),
    Between(Box<TExpr>, Box<TExpr>, Box<TExpr>),
    Call(Builtin, Vec<TExpr>),
    /// Una lista de valores (`["password", "totp"]`), fuera de un `in`.
    List(Vec<TExpr>),
}

impl TExpr {
    /// Términos raíz que usa, sin repetir y en orden de aparición.
    pub fn roots(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.collect_roots(&mut out);
        out
    }

    pub(crate) fn collect_roots(&self, out: &mut Vec<String>) {
        let mut push = |r: &String| {
            if !out.contains(r) {
                out.push(r.clone());
            }
        };
        match &self.kind {
            ExprKind::Path { root, .. } => push(root),
            ExprKind::Lit(_) => {}
            ExprKind::Neg(e) | ExprKind::Not(e) => e.collect_roots(out),
            ExprKind::Arith(_, a, b)
            | ExprKind::Compare(_, a, b)
            | ExprKind::Logic(_, a, b)
            | ExprKind::InAttr(a, b) => {
                a.collect_roots(out);
                b.collect_roots(out);
            }
            ExprKind::Call(_, xs) | ExprKind::List(xs) => {
                xs.iter().for_each(|x| x.collect_roots(out))
            }
            ExprKind::InList(a, xs) => {
                a.collect_roots(out);
                xs.iter().for_each(|x| x.collect_roots(out));
            }
            ExprKind::InRange(a, r) => {
                a.collect_roots(out);
                r.low.collect_roots(out);
                r.high.collect_roots(out);
            }
            ExprKind::Between(a, b, c) => {
                a.collect_roots(out);
                b.collect_roots(out);
                c.collect_roots(out);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TRange {
    pub low: Box<TExpr>,
    pub low_inclusive: bool,
    pub high: Box<TExpr>,
    pub high_inclusive: bool,
}

/// Regla compilada.
#[derive(Debug, Clone)]
pub struct RuleIr {
    /// `R-014`.
    pub id: String,
    /// `r_014`.
    pub fn_name: String,
    pub kind: RuleKind,
    pub statement: String,
    /// Términos raíz que recibe, en orden.
    pub params: Vec<String>,
    pub body: RuleBody,
}

#[derive(Debug, Clone)]
pub enum RuleBody {
    /// Condición booleana. La regla se cumple según su tipo: obligación y
    /// permiso, si la condición es verdadera; prohibición, si no lo es.
    Condition(TExpr),
    /// Derivación: el valor de `target` (atributo) es `value`. Con guarda
    /// opcional (`condition`).
    Derivation {
        target: TExpr,
        value: TExpr,
        guard: Option<TExpr>,
    },
    /// Definición sin condición: solo documenta.
    None,
}

/// Tabla de decisión compilada.
#[derive(Debug, Clone)]
pub struct DecisionIr {
    pub id: String,
    /// `d_001`.
    pub fn_name: String,
    /// `D001Output`.
    pub output_type: String,
    pub name: String,
    pub hit_policy: HitPolicy,
    pub params: Vec<String>,
    pub inputs: Vec<(String, TExpr)>,
    pub outputs: Vec<FieldDef>,
    pub rows: Vec<RowIr>,
}

#[derive(Debug, Clone)]
pub struct RowIr {
    pub cells: Vec<TCell>,
    pub outputs: Vec<TExpr>,
    pub description: Option<String>,
}

/// Celda de entrada: cualquier valor, o alguno de los tests (ninguno si
/// `negated`).
#[derive(Debug, Clone, PartialEq)]
pub enum TCell {
    Any,
    Tests { negated: bool, tests: Vec<TTest> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum TTest {
    Cmp(CmpOp, TExpr),
    Range(TRange),
    Eq(TExpr),
}

/// Operación del servicio.
#[derive(Debug, Clone)]
pub struct OperationIr {
    /// `ConfirmOrder`.
    pub id: String,
    /// `confirm_order`.
    pub fn_name: String,
    pub kind: OperationKind,
    pub exposure: Exposure,
    pub description: String,
    pub input: Vec<FieldDef>,
    pub output: Vec<FieldDef>,
    pub errors: Vec<String>,
    pub rules: Vec<String>,
    pub decisions: Vec<String>,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    /// Su flujo, si lo tiene: entonces su código se genera.
    pub flow: Option<FlowIr>,
    /// Ruta HTTP de una operación pública: (método, ruta). Por defecto
    /// `POST /<operación>` (`/confirm-order`).
    pub http: Option<(String, String)>,
}

/// Flujo de una operación, con tipos.
#[derive(Debug, Clone)]
pub struct FlowIr {
    /// La petición como tipo del dominio (`ConfirmOrderRequest`; su "término"
    /// es `confirm_order_request`, como el mensaje del .proto).
    pub request: TypeDef,
    /// La respuesta (`ConfirmOrderResponse`).
    pub response: TypeDef,
    pub vars: Vec<VarDef>,
    pub steps: Vec<StepIr>,
    /// Pasos `call`: funciones que escribe el programador.
    pub hooks: Vec<HookDef>,
}

#[derive(Debug, Clone)]
pub struct VarDef {
    pub name: String,
    pub kind: VarKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VarKind {
    /// Una entidad (puede faltar).
    One(String),
    /// Varias entidades.
    Many(String),
    /// Resultado de una tabla de decisión (`D001Output`).
    Decision { output_type: String, collect: bool },
    /// Lo que deja un paso `call` (`LoginIssueTokensOutput`).
    Hook { type_name: String },
}

#[derive(Debug, Clone)]
pub struct HookDef {
    pub name: String,
    pub description: String,
    /// Nombres de `BusinessError` con los que puede terminar.
    pub errors: Vec<String>,
    /// Variable donde deja lo que produce, con su tipo.
    pub output: Option<(String, TypeDef)>,
}

/// Cómo se busca una entidad.
#[derive(Debug, Clone)]
pub enum LoadBy {
    /// Por su clave (texto).
    Key(TExpr),
    /// La primera que cumple todo: (atributo de `item`, valor).
    Filter(Vec<(TExpr, TExpr)>),
    /// La única (o la de por defecto).
    Single,
}

/// Valor de un campo de la respuesta.
#[derive(Debug, Clone)]
pub enum ReturnValue {
    /// Una variable entera (un `ref` o una lista de `ref`).
    Var(String),
    Expr(TExpr),
    /// Sin valor (campo opcional).
    Null,
}

/// Paso de un flujo, con tipos. Los errores son nombres de `BusinessError`.
#[derive(Debug, Clone)]
pub enum StepIr {
    Load {
        var: String,
        term: String,
        by: LoadBy,
        error: Option<String>,
    },
    List {
        var: String,
        term: String,
        filter: Vec<(TExpr, TExpr)>,
    },
    Create {
        var: String,
        term: String,
        values: Vec<(FieldDef, TExpr)>,
        /// El término tiene `id` y no se da: se genera.
        gen_id: bool,
    },
    Check {
        rule_fn: String,
        args: Vec<String>,
        error: String,
    },
    Fail {
        when: TExpr,
        error: String,
    },
    Derive {
        rule_fn: String,
        args: Vec<String>,
        var: String,
        field: FieldDef,
    },
    Decide {
        decision_fn: String,
        args: Vec<String>,
        var: String,
        collect: bool,
        error: Option<String>,
    },
    Set {
        var: String,
        field: FieldDef,
        value: TExpr,
    },
    /// Añade `value` a la lista `field` de la variable.
    Append {
        var: String,
        field: FieldDef,
        value: TExpr,
    },
    Save {
        var: String,
        term: String,
        key: TExpr,
    },
    Delete {
        var: String,
        term: String,
        key: TExpr,
    },
    Call {
        name: String,
    },
    Return {
        fields: Vec<(FieldDef, ReturnValue)>,
    },
}

/// Error de negocio (`ORDER_BELOW_MINIMUM`).
#[derive(Debug, Clone)]
pub struct ErrorDef {
    pub id: String,
    /// `OrderBelowMinimum`.
    pub name: String,
    pub description: String,
    /// Reglas que lo producen.
    pub rules: Vec<String>,
    /// Código HTTP explícito (el del legacy).
    pub status: Option<u16>,
}

/// Caso de prueba de una regla o una decisión, con valores concretos.
#[derive(Debug, Clone, PartialEq)]
pub struct TestCase {
    /// Id de la regla o la decisión.
    pub subject: String,
    /// Nombre del test (`r_014_total_19_cumple`).
    pub name: String,
    /// Valores de entrada: ruta (`order.customer.tier`) y literal.
    pub inputs: Vec<(String, Lit)>,
    pub expected: Expected,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expected {
    /// La regla se cumple o no.
    Holds(bool),
    /// Salidas de la fila que encaja (`None` si no encaja ninguna).
    Row(Option<Vec<Lit>>),
}
