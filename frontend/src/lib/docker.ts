// Module Docker: the backing services in each module's compose (databases,
// cache) and the services of the project compose, which puts it all together
// (deploy/compose.yaml). Same as the myfactory-ship templates.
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
  /** Service name in the compose. */
  service: string;
  image: string;
  /** Module it belongs to ('' = the project's: the gateway). */
  module: string;
  /** Role ids (module, backing, gateway); pages compare against them, they are not shown. */
  role: "módulo" | "apoyo" | "pasarela";
  /** Published port or route in the gateway. */
  detail: string;
};

/** The project compose services: each module with its backing services, and the gateway. */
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
        ? `${m.route} (port ${m.port})`
        : `internal network, port ${m.port}`,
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
      detail: "port 8080",
    });
  }
  return out;
}

/** Project name in Docker (as myfactory-ship computes it): `My Shop` → `my-shop`. The "proyecto" fallback matches the backend. */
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
 * Preview URL of a frontend (`host` = `<module>.<project>`): a subdomain of
 * `localhost` (the browser resolves it without DNS) on the factory port, which
 * only listens locally.
 */
export function previewUrl(
  host: string,
  loc: { protocol: string; port: string },
): string {
  return `${loc.protocol}//${host}.localhost${loc.port ? `:${loc.port}` : ""}/`;
}
