// Plantillas del plan de un módulo, una por tipo. El plan lo escribe la
// persona: de él salen las reglas del módulo (o, en uno migrado, ajusta lo que
// sale del legacy). Las instrucciones van en comentarios HTML, que no se
// mandan al agente; se rellenan los párrafos y las viñetas.

import type { ModuleKind } from "../api/client";

/**
 * Lo que llevan por defecto los planes de las api y los servicios internos.
 * No cuenta como texto escrito por la persona: es la misma línea que
 * `myfactory_rules::plan::LOGS_LINE`.
 */
export const LOGS_LINE =
  "Añadir el servicio de logs de myfactory-logs para poder hacer el monitoreo de este servicio";

const FRONTEND = `# Plan de {name}

<!-- Frontend con React, Vite, TypeScript y Tailwind. Rellena lo que aplique y borra lo que no. Los comentarios como este no forman parte del plan. -->

## Objetivo
<!-- Para qué sirve la aplicación y quién la usa (perfiles de usuario). -->


## Pantallas
<!-- Una línea por pantalla: nombre — qué muestra y qué puede hacer la persona en ella. -->
-

## Navegación
<!-- Rutas, cómo se pasa de una pantalla a otra y cuáles necesitan sesión iniciada. -->
-

## Datos y API
<!-- Qué módulos api consume y qué operaciones usa cada pantalla (por ejemplo: "Catálogo usa api-tienda: listar productos"). -->
-

## Formularios y validaciones
<!-- Campos de cada formulario: obligatorios, formatos, límites y mensajes de error. -->
-

## Estados
<!-- Qué se ve mientras carga, sin datos, con error y sin permisos. -->
-

## Estilo, móvil y accesibilidad
<!-- Marca, colores, modo oscuro, cómo se ve en el móvil, uso con teclado y lector de pantalla. -->


## Criterios de aceptación
<!-- Qué tiene que poder hacer alguien para dar el módulo por terminado. -->
-
`;

const API = `# Plan de {name}

<!-- API pública en Rust (axum) con su OpenAPI. Rellena lo que aplique y borra lo que no. Los comentarios como este no forman parte del plan. -->

## Objetivo
<!-- Qué ofrece esta API y quién la usa (un frontend, otros sistemas, terceros). -->


## Recursos y endpoints
<!-- Una línea por endpoint: método y ruta — qué hace — quién puede usarlo. Ejemplo: "POST /orders — crea un pedido — clientes con sesión". -->
-

## Modelo de datos
<!-- Entidades con sus campos (tipo y si son obligatorios) y cómo se relacionan. -->
-

## Autenticación y permisos
<!-- Cómo se identifica quien llama (token, clave de API...) y qué puede hacer cada rol. -->


## Reglas de negocio y validaciones
<!-- Condiciones que se tienen que cumplir, cálculos y qué error devuelve cada caso (código HTTP y motivo). -->
-

## Servicios que usa
<!-- Servicios internos (gRPC) u otros sistemas a los que llama y para qué. -->
-

## Persistencia
<!-- Qué datos guarda y durante cuánto tiempo. Tiene su propia base de datos: los datos de otro módulo se piden por su API o su contrato, no se leen de sus tablas. -->


## No funcionales
<!-- Paginación, límites de uso, tiempos de respuesta, registros, idiomas. -->
- ${LOGS_LINE}
-

## Criterios de aceptación
<!-- Qué tiene que poder hacer alguien con la API para darla por terminada. -->
-
`;

const SERVICE = `# Plan de {name}

<!-- Servicio interno en Rust que expone sus operaciones por gRPC. Rellena lo que aplique y borra lo que no. Los comentarios como este no forman parte del plan. -->

## Responsabilidad
<!-- De qué se encarga este servicio y de qué no. -->


## Datos que gestiona
<!-- Entidades con sus campos (tipo, obligatorios, valores posibles) y sus relaciones. Son solo suyos: van en su propia base de datos, y los de otro módulo se piden por su contrato. -->
-

## Operaciones
<!-- Una línea por operación: nombre — qué recibe — qué devuelve — con qué errores puede terminar. -->
-

## Qué hace cada operación
<!-- Paso a paso: qué busca, qué comprueba, qué calcula, qué guarda y qué devuelve. -->
-

## Reglas de negocio
<!-- Condiciones que se tienen que cumplir, cálculos y tablas de decisión (por ejemplo, descuentos por tipo de cliente). -->
-

## Eventos
<!-- Qué avisa a otros servicios cuando pasa algo, y qué escucha. -->
-

## Dependencias
<!-- Otros servicios o sistemas externos (correo, pagos...) que necesita, y para qué. -->
- ${LOGS_LINE}
-

## Criterios de aceptación
<!-- Qué tiene que poder hacer quien lo llama para dar el servicio por terminado. -->
-
`;

const TEMPLATES: Record<ModuleKind, string> = { frontend: FRONTEND, api: API, service: SERVICE };

/** La plantilla del plan de un módulo de este tipo, con su nombre. */
export function planTemplate(kind: ModuleKind, name: string): string {
  return TEMPLATES[kind].replace("{name}", name.trim() || "el módulo");
}

/** El plan sin los comentarios de la plantilla. */
export function withoutComments(md: string): string {
  return md.replace(/<!--[\s\S]*?(-->|$)/g, "");
}

/**
 * El plan no dice nada: quitando comentarios, títulos, viñetas vacías, la
 * línea de logs por defecto y espacios, no queda texto. Una plantilla sin
 * rellenar está en blanco. Es la misma regla que `myfactory_rules::plan::is_blank`.
 */
export function planIsBlank(md: string): boolean {
  return withoutComments(md)
    .split("\n")
    .every((line) => {
      const t = line.trim();
      return (
        t === "" ||
        t.startsWith("#") ||
        t.replace(/^[-*+]\s*/, "") === LOGS_LINE || ["-", "*", "+", "- [ ]", "1.", "|"].includes(t) ||
        /^[-|: ]+$/.test(t)
      );
    });
}

/** El plan es la plantilla de algún tipo, sin tocar (con cualquier nombre). */
export function isUntouchedTemplate(md: string): boolean {
  const body = (s: string) => s.replace(/^# .*$/m, "").trim();
  return Object.values(TEMPLATES).some((t) => body(t) === body(md));
}
