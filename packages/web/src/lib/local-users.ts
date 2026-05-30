export const LOCAL_USER_ID_PREFIX = "local:";

export type LocalUserIdentity = {
  id: string;
  login: string;
  name: string;
  email: string;
};

export function normalizeLocalUsername(username: string): string {
  return username
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, "-")
    .replace(/-+/g, "-")
    .replace(/^[._-]+|[._-]+$/g, "");
}

export function localUserIdFromUsername(username: string): string {
  const normalized = normalizeLocalUsername(username);
  if (!normalized) {
    throw new Error("Local username is required");
  }
  return `${LOCAL_USER_ID_PREFIX}${normalized}`;
}

export function localUserEmailFromUsername(username: string): string {
  const normalized = normalizeLocalUsername(username);
  if (!normalized) {
    throw new Error("Local username is required");
  }
  return `${normalized}@local.open-inspect.test`;
}

export function buildLocalUserIdentity(input: {
  username: string;
  name?: string | null;
  email?: string | null;
}): LocalUserIdentity {
  const login = normalizeLocalUsername(input.username);
  if (!login) {
    throw new Error("Local username is required");
  }

  const name = input.name?.trim() || input.username.trim() || login;
  const email = input.email?.trim() || localUserEmailFromUsername(login);

  return {
    id: `${LOCAL_USER_ID_PREFIX}${login}`,
    login,
    name,
    email,
  };
}
