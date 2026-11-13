// Piezas de interfaz comunes.
import type { ButtonHTMLAttributes, ReactNode } from "react";

export function Button({
  variant = "primary",
  className = "",
  ...props
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: "primary" | "secondary" | "danger" }) {
  const styles = {
    primary: "bg-primary text-white hover:bg-primary-hover disabled:bg-primary/40 disabled:text-white/60",
    secondary: "border border-line bg-surface text-fg hover:border-muted hover:bg-elevated disabled:text-muted/60",
    danger: "bg-danger/90 text-bg hover:bg-danger disabled:bg-danger/40",
  }[variant];
  return (
    <button
      className={`inline-flex min-h-9 items-center justify-center rounded-lg px-4 text-sm font-semibold transition-colors disabled:cursor-not-allowed ${styles} ${className}`}
      {...props}
    />
  );
}

export function Card({ title, actions, children }: { title?: string; actions?: ReactNode; children: ReactNode }) {
  return (
    <section className="rounded-xl border border-line bg-surface p-5">
      {(title || actions) && (
        <header className="mb-4 flex items-center justify-between gap-4">
          {title && <h2 className="text-base font-semibold">{title}</h2>}
          {actions}
        </header>
      )}
      {children}
    </section>
  );
}

export function PageHeader({ title, description }: { title: string; description?: string }) {
  return (
    <div className="mb-6">
      <h1 className="text-3xl font-semibold">{title}</h1>
      {description && <p className="mt-1 text-sm text-muted">{description}</p>}
    </div>
  );
}

export function ErrorText({ error }: { error: string | null }) {
  if (!error) return null;
  return <p className="mt-2 rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm text-danger">{error}</p>;
}

export function Pending({ phase, children }: { phase: string; children: ReactNode }) {
  return (
    <div className="rounded-lg border border-dashed border-line bg-bg/40 px-4 py-3 text-sm text-muted">
      <span className="mr-2 rounded bg-violet/20 px-1.5 py-0.5 text-xs font-medium text-[#c4a1ff]">{phase}</span>
      {children}
    </div>
  );
}

export const inputClass =
  "w-full rounded-lg border border-line bg-elevated px-3 py-1.5 text-sm text-fg placeholder:text-muted/70 focus:border-primary focus:outline-none";
