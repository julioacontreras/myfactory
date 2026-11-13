// Logotipo de MyFactory: una fábrica dibujada como un grafo, con el degradado
// azul → violeta de la familia MyGraph (branding/logo-mark.svg).

export function LogoMark({ size = 28 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 64 64" aria-hidden="true">
      <defs>
        <linearGradient id="mf-edge" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="64" y2="64">
          <stop offset="0" stopColor="#2f86ff" />
          <stop offset="1" stopColor="#8b2cf5" />
        </linearGradient>
      </defs>
      <g fill="none" stroke="url(#mf-edge)" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round">
        <polyline points="7,33 17,23 17,33 27,23 27,33 37,23 37,33 55,33" />
        <polyline points="7,33 7,56 55,56 55,33" />
        <line x1="47" y1="33" x2="47" y2="15" />
        <line x1="47" y1="11" x2="55" y2="5" opacity=".7" />
        <line x1="24" y1="46" x2="17" y2="33" />
        <line x1="24" y1="46" x2="27" y2="33" />
        <line x1="24" y1="46" x2="40" y2="46" />
        <line x1="40" y1="46" x2="55" y2="56" />
      </g>
      <circle cx="17" cy="23" r="3.6" fill="#1a8bff" />
      <circle cx="27" cy="23" r="3.6" fill="#1170ff" />
      <circle cx="37" cy="23" r="3.6" fill="#2f6dff" />
      <circle cx="47" cy="11" r="4.2" fill="#7a34f5" />
      <circle cx="55" cy="5" r="2.6" fill="#8b2cf5" />
      <circle cx="24" cy="46" r="6.5" fill="#0a63f0" />
      <circle cx="40" cy="46" r="4.2" fill="#5b45f5" />
      <circle cx="7" cy="56" r="3.8" fill="#1a6dff" />
      <circle cx="55" cy="56" r="3.8" fill="#8b2cf5" />
    </svg>
  );
}

/** "My" en claro y "Factory" con el degradado, como el logotipo de MyGraph. */
export function Logo({ size = 28 }: { size?: number }) {
  return (
    <span className="flex items-center gap-2.5">
      <LogoMark size={size} />
      <span className="font-display text-xl font-semibold tracking-tight">
        <span className="text-fg">My</span>
        <span className="gradient-text-light">Factory</span>
      </span>
    </span>
  );
}
