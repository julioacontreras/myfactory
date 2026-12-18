// Plan templates for a module, one per kind. The plan is written by the
// person: the module's rules come from it (or, in a migrated module, it adjusts
// what comes from legacy/). Instructions go in HTML comments, which are not
// sent to the agent; the paragraphs and bullets are filled in.

import type { ModuleKind } from "../api/client";

/**
 * Default line in the plans of APIs and internal services.
 * It does not count as text written by the person: it is the same line as
 * `myfactory_rules::plan::LOGS_LINE` (kept verbatim so both sides match).
 */
export const LOGS_LINE =
  "Añadir el servicio de logs de myfactory-logs para poder hacer el monitoreo de este servicio";

const FRONTEND = `# Plan for {name}

<!-- Frontend with React, Vite, TypeScript and Tailwind. Fill in what applies and delete the rest. Comments like this one are not part of the plan. -->

## Goal
<!-- What the application is for and who uses it (user profiles). -->


## Screens
<!-- One line per screen: name — what it shows and what the person can do there. -->
-

## Navigation
<!-- Routes, how to get from one screen to another, and which ones need a signed-in session. -->
-

## Data and API
<!-- Which api modules it consumes and which operations each screen uses (for example: "Catalog uses api-shop: list products"). -->
-

## Forms and validation
<!-- Fields of each form: required, formats, limits and error messages. -->
-

## States
<!-- What is shown while loading, with no data, on error and without permissions. -->
-

## Style, mobile and accessibility
<!-- Brand, colors, dark mode, how it looks on mobile, keyboard and screen reader use. -->


## Acceptance criteria
<!-- What someone must be able to do for the module to be considered done. -->
-
`;

const API = `# Plan for {name}

<!-- Public API in Rust (axum) with its OpenAPI. Fill in what applies and delete the rest. Comments like this one are not part of the plan. -->

## Goal
<!-- What this API offers and who uses it (a frontend, other systems, third parties). -->


## Resources and endpoints
<!-- One line per endpoint: method and path — what it does — who can use it. Example: "POST /orders — creates an order — signed-in customers". -->
-

## Data model
<!-- Entities with their fields (type and whether required) and how they relate. -->
-

## Authentication and permissions
<!-- How the caller is identified (token, API key...) and what each role can do. -->


## Business rules and validation
<!-- Conditions that must hold, calculations, and which error each case returns (HTTP code and reason). -->
-

## Services it uses
<!-- Internal services (gRPC) or other systems it calls, and why. -->
-

## Persistence
<!-- What data it stores and for how long. It has its own database: another module's data is requested through its API or contract, not read from its tables. -->


## Non-functional
<!-- Pagination, rate limits, response times, logging, languages. -->
- ${LOGS_LINE}
-

## Acceptance criteria
<!-- What someone must be able to do with the API for it to be considered done. -->
-
`;

const SERVICE = `# Plan for {name}

<!-- Internal service in Rust that exposes its operations over gRPC. Fill in what applies and delete the rest. Comments like this one are not part of the plan. -->

## Responsibility
<!-- What this service is in charge of, and what it is not. -->


## Data it manages
<!-- Entities with their fields (type, required, possible values) and their relations. They belong to it alone: they go in its own database, and another module's data is requested through its contract. -->
-

## Operations
<!-- One line per operation: name — what it receives — what it returns — which errors it can end with. -->
-

## What each operation does
<!-- Step by step: what it looks up, what it checks, what it calculates, what it stores and what it returns. -->
-

## Business rules
<!-- Conditions that must hold, calculations and decision tables (for example, discounts by customer type). -->
-

## Events
<!-- What it notifies other services about when something happens, and what it listens to. -->
-

## Dependencies
<!-- Other services or external systems (email, payments...) it needs, and why. -->
- ${LOGS_LINE}
-

## Acceptance criteria
<!-- What a caller must be able to do for the service to be considered done. -->
-
`;

const TEMPLATES: Record<ModuleKind, string> = { frontend: FRONTEND, api: API, service: SERVICE };

/** The plan template for a module of this kind, with its name. */
export function planTemplate(kind: ModuleKind, name: string): string {
  return TEMPLATES[kind].replace("{name}", name.trim() || "the module");
}

/** The plan without the template comments. */
export function withoutComments(md: string): string {
  return md.replace(/<!--[\s\S]*?(-->|$)/g, "");
}

/**
 * The plan says nothing: after removing comments, headings, empty bullets, the
 * default logs line and whitespace, no text is left. An unfilled template is
 * blank. Same rule as `myfactory_rules::plan::is_blank`.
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

/** The plan is some kind's template, untouched (with any name). */
export function isUntouchedTemplate(md: string): boolean {
  const body = (s: string) => s.replace(/^# .*$/m, "").trim();
  return Object.values(TEMPLATES).some((t) => body(t) === body(md));
}
