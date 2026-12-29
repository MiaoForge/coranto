import logoDarkUrl from "../assets/brand/coranto-logo-dark.svg";
import logoLightUrl from "../assets/brand/coranto-logo-light.svg";
import markDarkUrl from "../assets/brand/coranto-mark-dark.svg";
import markLightUrl from "../assets/brand/coranto-mark-light.svg";

interface BrandAppIconProps {
  className?: string;
  iconClassName?: string;
  title?: string;
  "aria-label"?: string;
}

/**
 * Compact dark-tile Coranto app icon matching `coranto-app-icon.svg` without
 * macOS outer padding so it aligns cleanly with toolbar and rail controls.
 */
export function BrandAppIcon({
  className = "w-[30px] h-[30px] rounded-[8px]",
  iconClassName = "w-[70%] h-[70%]",
  title,
  "aria-label": ariaLabel,
}: BrandAppIconProps) {
  return (
    <div
      className={`bg-gradient-to-br from-[#222428] to-[#141518] ring-1 ring-inset ring-white/[0.08] flex items-center justify-center select-none ${className}`}
      title={title}
      aria-label={ariaLabel}
    >
      <img
        src={markLightUrl}
        alt={ariaLabel ? "" : "Coranto"}
        aria-hidden={Boolean(ariaLabel)}
        draggable={false}
        className={`${iconClassName} object-contain pointer-events-none`}
      />
    </div>
  );
}

interface BrandMarkProps {
  /** Surface tone behind the mark: `"light"` renders dark ink, `"dark"` renders light ink. */
  surface?: "light" | "dark";
  className?: string;
  alt?: string;
}

export function BrandMark({
  surface = "light",
  className = "w-4 h-4",
  alt = "",
}: BrandMarkProps) {
  return (
    <img
      src={surface === "dark" ? markLightUrl : markDarkUrl}
      alt={alt}
      aria-hidden={alt === ""}
      draggable={false}
      className={`${className} object-contain select-none pointer-events-none`}
    />
  );
}

interface BrandLogoProps {
  /** Surface tone behind the logo: `"light"` renders dark ink, `"dark"` renders light ink. */
  surface?: "light" | "dark";
  className?: string;
  alt?: string;
}

export function BrandLogo({
  surface = "light",
  className = "h-8 w-auto",
  alt = "Coranto",
}: BrandLogoProps) {
  return (
    <img
      src={surface === "dark" ? logoDarkUrl : logoLightUrl}
      alt={alt}
      draggable={false}
      className={`${className} object-contain select-none pointer-events-none`}
    />
  );
}
