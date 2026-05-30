// @vitest-environment jsdom
/// <reference types="@testing-library/jest-dom" />

import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import * as matchers from "@testing-library/jest-dom/matchers";
import { MetadataSection } from "./metadata-section";

expect.extend(matchers);

vi.mock("next/link", () => ({
  default: ({ children, href, ...props }: React.ComponentProps<"a">) => (
    <a href={typeof href === "string" ? href : "#"} {...props}>
      {children}
    </a>
  ),
}));

describe("MetadataSection", () => {
  it("renders PR badge data from artifact metadata keys", () => {
    render(
      <MetadataSection
        createdAt={Date.now()}
        baseBranch="main"
        artifacts={[
          {
            id: "artifact-pr-1",
            type: "pr",
            url: "https://github.com/acme/web-app/pull/42",
            metadata: {
              prNumber: 42,
              prState: "open",
            },
            createdAt: 1234,
          },
        ]}
      />
    );

    expect(screen.getByRole("link", { name: "#42" })).toBeInTheDocument();
    expect(screen.getByText("open")).toBeInTheDocument();
  });

  it("uses the session provider for repository and branch links", () => {
    render(
      <MetadataSection
        createdAt={Date.now()}
        baseBranch="trunk"
        branchName="feature/demo"
        repoProvider="gitlab"
        repoOwner="platform"
        repoName="service"
      />
    );

    expect(screen.getByRole("link", { name: "trunk" })).toHaveAttribute(
      "href",
      "https://gitlab.com/platform/service/-/tree/trunk"
    );
    expect(screen.getByRole("link", { name: "feature/demo" })).toHaveAttribute(
      "href",
      "https://gitlab.com/platform/service/-/tree/feature%2Fdemo"
    );
    expect(screen.getByRole("link", { name: "platform/service" })).toHaveAttribute(
      "href",
      "https://gitlab.com/platform/service"
    );
  });
});
