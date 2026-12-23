import { startScheduledWorkflow, parseSchedulerError } from "./ipc/workflow";

const MAX_START_ATTEMPTS = 10;

/**
 * Starts a scheduled workflow, retrying one port up each time the configured
 * port is already bound. Returns the first busy port when a fallback was
 * needed, else `null`.
 */
export async function startWithPortFallback(id: string): Promise<number | null> {
  let portOverride: number | undefined;
  let busyPort: number | null = null;
  for (let i = 0; i < MAX_START_ATTEMPTS; i++) {
    try {
      await startScheduledWorkflow(id, portOverride);
      return busyPort;
    } catch (err) {
      const parsed = parseSchedulerError(String(err));
      if (parsed.error_kind !== "port_conflict" || i === MAX_START_ATTEMPTS - 1) throw err;
      busyPort ??= parsed.port;
      portOverride = parsed.port + 1;
    }
  }
  return busyPort;
}

export function describeSchedulerError(err: unknown): string {
  const parsed = parseSchedulerError(String(err));
  switch (parsed.error_kind) {
    case "not_schedulable":    return "no Schedule, Webhook, or trigger-plugin trigger on this workflow";
    case "workflow_not_found": return "workflow was deleted";
    case "already_running":    return "already running";
    case "port_conflict":      return `port ${parsed.port} is in use by "${parsed.held_by_workflow_name}"`;
    case "other":              return parsed.message;
  }
}
