import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import logoDarkUrl from "../assets/brand/coranto-logo-dark.svg";
import logoLightUrl from "../assets/brand/coranto-logo-light.svg";
import markDarkUrl from "../assets/brand/coranto-mark-dark.svg";
import markLightUrl from "../assets/brand/coranto-mark-light.svg";
import { AuthGate } from "../components/AuthGate";
import { BrandAppIcon, BrandLogo, BrandMark } from "../components/BrandMark";
import { IconRail } from "../components/IconRail";

describe("BrandMark assets and integration", () => {
  it("renders light and dark surface variants with matching SVG assets", () => {
    const { rerender } = render(<BrandLogo surface="light" />);
    expect(screen.getByRole("img", { name: "Coranto" })).toHaveAttribute(
      "src",
      logoLightUrl,
    );

    rerender(<BrandLogo surface="dark" />);
    expect(screen.getByRole("img", { name: "Coranto" })).toHaveAttribute(
      "src",
      logoDarkUrl,
    );

    rerender(<BrandMark surface="light" alt="Coranto mark" />);
    expect(screen.getByRole("img", { name: "Coranto mark" })).toHaveAttribute(
      "src",
      markDarkUrl,
    );

    rerender(<BrandMark surface="dark" alt="Coranto mark" />);
    expect(screen.getByRole("img", { name: "Coranto mark" })).toHaveAttribute(
      "src",
      markLightUrl,
    );
  });

  it("renders the Coranto brand icon in IconRail and AuthGate", () => {
    const { container } = render(
      <>
        <IconRail worktreeBuildStatus="idle" canPrepareSeries={false} />
        <AuthGate onSignIn={vi.fn().mockResolvedValue(undefined)} />
      </>,
    );

    const railNav = screen.getByRole("navigation", { name: "主视图导航" });
    const railIcon = railNav.querySelector("img");
    expect(railIcon).not.toBeNull();
    expect(railIcon).toHaveAttribute("src", markLightUrl);

    const allBrandImgs = container.querySelectorAll("img");
    expect(allBrandImgs).toHaveLength(2);
    for (const img of allBrandImgs) {
      expect(img).toHaveAttribute("src", markLightUrl);
    }
  });

  it("renders BrandAppIcon with accessible label", () => {
    render(<BrandAppIcon aria-label="Coranto" title="Coranto" />);
    const badge = screen.getByLabelText("Coranto");
    expect(badge.querySelector("img")).toHaveAttribute("src", markLightUrl);
  });
});
