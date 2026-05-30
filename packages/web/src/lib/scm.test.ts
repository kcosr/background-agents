import { describe, it, expect, afterEach, vi } from "vitest";
import { getScmRepoUrl, getScmBranchUrl } from "./scm";

describe("scm", () => {
  const originalEnv = process.env.NEXT_PUBLIC_SCM_PROVIDER;

  afterEach(() => {
    if (originalEnv === undefined) {
      delete process.env.NEXT_PUBLIC_SCM_PROVIDER;
    } else {
      process.env.NEXT_PUBLIC_SCM_PROVIDER = originalEnv;
    }
    vi.resetModules();
  });

  function setProvider(value: string | undefined) {
    if (value === undefined) {
      delete process.env.NEXT_PUBLIC_SCM_PROVIDER;
    } else {
      process.env.NEXT_PUBLIC_SCM_PROVIDER = value;
    }
  }

  describe("getScmRepoUrl", () => {
    it("defaults to github when env is unset", () => {
      setProvider(undefined);
      expect(getScmRepoUrl(undefined, "acme", "app")).toBe("https://github.com/acme/app");
    });

    it("returns github URL", () => {
      expect(getScmRepoUrl("github", "acme", "app")).toBe("https://github.com/acme/app");
    });

    it("returns gitlab URL", () => {
      expect(getScmRepoUrl("gitlab", "acme", "app")).toBe("https://gitlab.com/acme/app");
    });

    it("returns bitbucket URL", () => {
      expect(getScmRepoUrl("bitbucket", "acme", "app")).toBe("https://bitbucket.org/acme/app");
    });

    it("uses env provider when no explicit provider is supplied", () => {
      setProvider("gitlab");
      expect(getScmRepoUrl(undefined, "acme", "app")).toBe("https://gitlab.com/acme/app");
    });

    it("encodes owner and name", () => {
      expect(getScmRepoUrl("github", "my org", "my repo")).toBe(
        "https://github.com/my%20org/my%20repo"
      );
    });
  });

  describe("getScmBranchUrl", () => {
    it("returns github branch URL by default", () => {
      setProvider(undefined);
      expect(getScmBranchUrl(undefined, "acme", "app", "main")).toBe(
        "https://github.com/acme/app/tree/main"
      );
    });

    it("returns gitlab branch URL with /-/tree/ path", () => {
      expect(getScmBranchUrl("gitlab", "acme", "app", "main")).toBe(
        "https://gitlab.com/acme/app/-/tree/main"
      );
    });

    it("returns bitbucket branch URL with /src/ path", () => {
      expect(getScmBranchUrl("bitbucket", "acme", "app", "main")).toBe(
        "https://bitbucket.org/acme/app/src/main"
      );
    });

    it("encodes branch names with special characters", () => {
      expect(getScmBranchUrl("github", "acme", "app", "feat/my branch")).toBe(
        "https://github.com/acme/app/tree/feat%2Fmy%20branch"
      );
    });

    it("encodes owner and name", () => {
      expect(getScmBranchUrl("gitlab", "my org", "my repo", "main")).toBe(
        "https://gitlab.com/my%20org/my%20repo/-/tree/main"
      );
    });
  });
});
