// Docker de los módulos: los servicios de apoyo que van en el compose de
// cada uno (bases de datos, caché) y los servicios del compose del proyecto,
// que lo junta todo (deploy/compose.yaml). Igual que las plantillas de
// myfactory-ship.
import type { ShipModule } from "../api/client";

export const BACKING: Record<
  string,
  {
    label: string;
    image: string;
    suffix: string;
    env: string;
    password?: string;
  }
> = {
  postgres: {
    label: "PostgreSQL",
    image: "postgres:17-alpine",
    suffix: "db",
    env: "DATABASE_URL",
    password: "POSTGRES_PASSWORD",
  },
  mysql: {
    label: "MySQL",
    image: "mysql:8.4",
    suffix: "mysql",
    env: "DATABASE_URL",
    password: "MYSQL_ROOT_PASSWORD",
  },
  redis: {
    label: "Redis",
    image: "redis:7-alpine",
    suffix: "redis",
    env: "REDIS_URL",
  },
  mongodb: {
    label: "MongoDB",
    image: "mongo:7",
    suffix: "mongo",
    env: "MONGODB_URI",
  },
};

export const GATEWAY_IMAGE = "nginxinc/nginx-unprivileged:1.27-alpine";

export type ComposeService = {
  /** Nombre del servicio en el compose. */
  service: string;
  image: string;
  /** Módulo al que pertenece ('' = del proyecto: la pasarela). */
  module: string;
  role: "módulo" | "apoyo" | "pasarela";
  /** Puerto publicado o ruta en la pasarela. */
  detail: string;
};

/** Los servicios del compose del proyecto: cada módulo con los suyos de apoyo, y la pasarela. */
export function composeServices(
  project: string,
  modules: ShipModule[],
): ComposeService[] {
  const out: ComposeService[] = [];
  const deployable = modules.filter((m) => !m.skipped);
  for (const m of deployable) {
    out.push({
      service: m.name,
      image: `${project}/${m.name}`,
      module: m.name,
      role: "módulo",
      detail: m.route
        ? `${m.route} (puerto ${m.port})`
        : `red interna, puerto ${m.port}`,
    });
    for (const b of m.backing) {
      const info = BACKING[b];
      if (!info) continue;
      out.push({
        service: `${m.name}-${info.suffix}`,
        image: info.image,
        module: m.name,
        role: "apoyo",
        detail: info.label,
      });
    }
  }
  if (deployable.some((m) => m.route)) {
    out.push({
      service: "gateway",
      image: GATEWAY_IMAGE,
      module: "",
      role: "pasarela",
      detail: "puerto 8080",
    });
  }
  return out;
}

/** Nombre del proyecto en Docker (como lo calcula myfactory-ship): `Mi Tienda` → `mi-tienda`. */
export function projectSlug(name: string): string {
  const s = name
    .toLowerCase()
    .replace(/[^a-z0-9]/g, "-")
    .split("-")
    .filter(Boolean)
    .join("-")
    .slice(0, 40)
    .replace(/^-+|-+$/g, "");
  return s || "proyecto";
}

/**
 * URL de la vista previa de un frontend (`host` = `<módulo>.<proyecto>`): un
 * subdominio de `localhost` (el navegador lo resuelve sin DNS) en el puerto
 * de la fábrica, que solo escucha en local.
 */
export function previewUrl(
  host: string,
  loc: { protocol: string; port: string },
): string {
  return `${loc.protocol}//${host}.localhost${loc.port ? `:${loc.port}` : ""}/`;
}
