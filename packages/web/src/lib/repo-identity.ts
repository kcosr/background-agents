import type { ScmProvider } from "@open-inspect/shared";

export type RepoProvider = Extract<ScmProvider, "github" | "gitlab">;

export interface RepoIdentity {
  provider: RepoProvider;
  owner: string;
  name: string;
  fullName: string;
}

export function getRepoKey(repo: RepoIdentity): string {
  return `${repo.provider}:${repo.fullName}`;
}

export function getRepoDescription(repo: RepoIdentity & { private?: boolean }): string {
  return `${repo.provider}:${repo.owner}${repo.private ? " \u2022 private" : ""}`;
}
