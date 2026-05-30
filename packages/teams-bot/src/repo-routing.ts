import type { BotFrameworkActivity, Env } from "./types";

type RepoMappings = Record<string, string>;

export function resolveRepoForActivity(activity: BotFrameworkActivity, env: Env): string | null {
  const explicitRepo = activity.channelData?.openInspect?.repo;
  if (typeof explicitRepo === "string" && explicitRepo.trim()) {
    return explicitRepo.trim();
  }

  const mappings = parseRepoMappings(env.TEAMS_REPO_MAPPINGS_JSON);
  const teamId = activity.channelData?.team?.id;
  const channelId = activity.channelData?.channel?.id;
  const conversationId = activity.conversation?.id;

  for (const key of [
    teamId ? `team:${teamId}` : null,
    channelId ? `channel:${channelId}` : null,
    conversationId ? `conversation:${conversationId}` : null,
    "default",
  ]) {
    if (key && mappings[key]) return mappings[key];
  }

  return env.TEAMS_DEFAULT_REPO?.trim() || null;
}

export function attachResolvedRepo(
  activity: BotFrameworkActivity,
  repo: string
): BotFrameworkActivity {
  return {
    ...activity,
    channelData: {
      ...(activity.channelData ?? {}),
      openInspect: {
        ...(activity.channelData?.openInspect ?? {}),
        repo,
      },
    },
  };
}

function parseRepoMappings(raw: string | undefined): RepoMappings {
  if (!raw?.trim()) return {};
  const parsed = JSON.parse(raw) as unknown;
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error("TEAMS_REPO_MAPPINGS_JSON must be an object");
  }
  const mappings: RepoMappings = {};
  for (const [key, value] of Object.entries(parsed)) {
    if (typeof value === "string" && value.trim()) {
      mappings[key] = value.trim();
    }
  }
  return mappings;
}
