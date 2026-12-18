// MyFactory logo: the silhouette with the blue → violet gradient
// (branding/logo-mark.png, copied to public/logo-mark.png).

export function LogoMark({ size = 28 }: { size?: number }) {
  return (
    <img
      src="/logo-mark.png"
      width={size}
      height={size}
      alt=""
      aria-hidden="true"
      className="shrink-0 select-none"
      draggable={false}
    />
  );
}

/** "My" in light and "Factory" with the gradient, as in branding/logo.png. */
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
