import type { BotFrameworkActivity, ControlPlaneSessionResponse, Env } from "./types";

export async function forwardActivityToControlPlane(
  env: Env,
  activity: BotFrameworkActivity
): Promise<ControlPlaneSessionResponse> {
  const baseUrl = requiredUrl(env.CONTROL_PLANE_URL, "CONTROL_PLANE_URL");
  const headers = new Headers({
    "content-type": "application/json",
  });
  if (env.OI_TEAMS_ACTIVITY_SECRET) {
    headers.set("authorization", `Bearer ${env.OI_TEAMS_ACTIVITY_SECRET}`);
  }

  const response = await fetch(`${baseUrl}/integrations/teams/activities`, {
    method: "POST",
    headers,
    body: JSON.stringify(activity),
  });
  if (!response.ok) {
    const body = await response.text();
    throw new Error(`control plane returned ${response.status}: ${body}`);
  }
  return (await response.json()) as ControlPlaneSessionResponse;
}

function requiredUrl(value: string | undefined, name: string): string {
  if (!value?.trim()) throw new Error(`${name} is required`);
  return value.trim().replace(/\/+$/, "");
}
