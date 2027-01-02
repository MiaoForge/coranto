import type { ComponentType } from "react";
import agyIconUrl from "../assets/providers/agy.svg";
import codexIconUrl from "../assets/providers/codex.svg";
import ompIconUrl from "../assets/providers/omp.svg";

export interface ProviderIconProps {
  size?: number | string;
  className?: string;
}

export type ProviderIconComponent = ComponentType<ProviderIconProps>;

function BrandSvgImg({
  src,
  size = 16,
  className,
}: ProviderIconProps & { src: string }) {
  return (
    <img
      src={src}
      alt=""
      aria-hidden="true"
      width={size}
      height={size}
      style={{ width: size, height: size }}
      className={className ? `inline-block object-contain ${className}` : "inline-block object-contain"}
    />
  );
}

export function CodexIcon(props: ProviderIconProps) {
  return <BrandSvgImg src={codexIconUrl} {...props} />;
}

export function OmpIcon(props: ProviderIconProps) {
  return <BrandSvgImg src={ompIconUrl} {...props} />;
}

export function AgyIcon(props: ProviderIconProps) {
  return <BrandSvgImg src={agyIconUrl} {...props} />;
}
