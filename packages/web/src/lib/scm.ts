/**
 * Source control manager URL utilities.
 *
 * Generates provider-appropriate URLs for repos and branches.
 * When a session or repository has an explicit provider, that provider wins.
 * Otherwise the active provider is read from NEXT_PUBLIC_SCM_PROVIDER.
 */

import type { ScmProvider } from "@open-inspect/shared";

const BASE_URLS: Record<ScmProvider, string> = {
  github: "https://github.com",
  gitlab: "https://gitlab.com",
  bitbucket: "https://bitbucket.org",
};

function getProvider(): ScmProvider {
  const val = process.env.NEXT_PUBLIC_SCM_PROVIDER?.toLowerCase().trim();
  if (val === "github" || val === "gitlab" || val === "bitbucket") return val;
  return "github";
}

function resolveProvider(provider?: ScmProvider): ScmProvider {
  return provider ?? getProvider();
}

export function getScmRepoUrl(
  provider: ScmProvider | undefined,
  owner: string,
  name: string
): string {
  const resolvedProvider = resolveProvider(provider);
  return `${BASE_URLS[resolvedProvider]}/${encodeURIComponent(owner)}/${encodeURIComponent(name)}`;
}

export function getScmBranchUrl(
  provider: ScmProvider | undefined,
  owner: string,
  name: string,
  branch: string
): string {
  const resolvedProvider = resolveProvider(provider);
  const encodedOwner = encodeURIComponent(owner);
  const encodedName = encodeURIComponent(name);
  const encodedBranch = encodeURIComponent(branch);
  if (resolvedProvider === "gitlab") {
    return `${BASE_URLS[resolvedProvider]}/${encodedOwner}/${encodedName}/-/tree/${encodedBranch}`;
  }
  if (resolvedProvider === "bitbucket") {
    return `${BASE_URLS[resolvedProvider]}/${encodedOwner}/${encodedName}/src/${encodedBranch}`;
  }
  return `${BASE_URLS[resolvedProvider]}/${encodedOwner}/${encodedName}/tree/${encodedBranch}`;
}
