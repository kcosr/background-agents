import { Hono } from "hono";
import { authenticateTeamsRequest, verifyCallbackSecret } from "./auth";
import { sendBotFrameworkReply } from "./bot-framework";
import { forwardActivityToControlPlane } from "./control-plane";
import { attachResolvedRepo, resolveRepoForActivity } from "./repo-routing";
import type { BotFrameworkActivity, Env, TeamsCallbackPayload } from "./types";

export const app = new Hono<{ Bindings: Env }>();

app.get("/health", (c) => c.json({ status: "healthy", service: "open-inspect-teams-bot" }));

app.post("/api/messages", async (c) => {
  let activity: BotFrameworkActivity;
  try {
    activity = await c.req.json<BotFrameworkActivity>();
  } catch {
    return c.json({ error: "invalid JSON activity" }, 400);
  }

  const auth = await authenticateTeamsRequest(c.req.raw, c.env, activity);
  if (!auth.ok) return c.json({ error: auth.error }, auth.status as 401 | 503 | 501);

  if (activity.type !== "message") {
    return c.json({ ok: true, ignored: true, reason: "unsupported_activity_type" });
  }

  let repo: string | null;
  try {
    repo = resolveRepoForActivity(activity, c.env);
  } catch (error) {
    return c.json({ error: error instanceof Error ? error.message : String(error) }, 400);
  }
  if (!repo) {
    return c.json({ error: "Teams activity could not be mapped to a repository" }, 400);
  }

  try {
    const result = await forwardActivityToControlPlane(c.env, attachResolvedRepo(activity, repo));
    return c.json({
      ok: true,
      sessionId: result.sessionId,
      integrationEventId: result.integrationEventId,
      duplicate: result.duplicate ?? false,
    });
  } catch (error) {
    return c.json({ error: error instanceof Error ? error.message : String(error) }, 502);
  }
});

app.post("/callbacks/session-started", async (c) => {
  const auth = verifyCallbackSecret(c.req.raw, c.env);
  if (!auth.ok) return c.json({ error: auth.error }, auth.status as 401);

  let payload: TeamsCallbackPayload;
  try {
    payload = await c.req.json<TeamsCallbackPayload>();
  } catch {
    return c.json({ error: "invalid JSON callback" }, 400);
  }

  try {
    const result = await sendBotFrameworkReply(c.env, payload);
    return c.json({ ok: true, ...result }, result.sent ? 200 : 202);
  } catch (error) {
    return c.json({ error: error instanceof Error ? error.message : String(error) }, 502);
  }
});

export default app;
