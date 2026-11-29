import type { EmailAiAction, EmailAiProvider, EmailAiResult, EmailAiSettings } from "./types";

const emailAiActions = ["translate", "summarize"] as const;
export interface EmailAiRoute {
  provider_id: string;
  model: string;
  endpoint: string;
  version: string;
}
export type EmailAiRoutes = Record<EmailAiAction, EmailAiRoute | null>;
export interface EmailAiTicket extends EmailAiRoute { messageId: string; action: EmailAiAction; generation: number }

export function endpointHost(endpoint: string) {
  try { return new URL(endpoint).host; } catch { return endpoint; }
}

export function selectedEmailAiModel(providers: EmailAiProvider[]) {
  let selected: { provider: EmailAiProvider; model: string } | null = null;
  for (const provider of providers) {
    for (const entry of provider.models) {
      if (!entry.enabled) continue;
      if (selected) return null;
      selected = { provider, model: entry.model };
    }
  }
  return selected;
}

export function emailAiRoutes(settings: EmailAiSettings): EmailAiRoutes {
  const selected = selectedEmailAiModel(settings.providers);
  if (!selected) return { translate: null, summarize: null };
  const route = { provider_id: selected.provider.id, model: selected.model, endpoint: selected.provider.endpoint };
  return {
    translate: settings.translation_enabled ? { ...route, version: settings.translation_version } : null,
    summarize: settings.summarization_enabled ? { ...route, version: settings.summarization_version } : null,
  };
}

export function sameEmailAiRoute(left: EmailAiRoute | null, right: EmailAiRoute | null): boolean {
  if (!left || !right) return left === right;
  return left.provider_id === right.provider_id && left.model === right.model
    && left.endpoint === right.endpoint && left.version === right.version;
}

/** Track a view generation as well as its IDs, so leaving and returning to a mail
 * cannot accept a response from the previous visit. No mail or result is persisted. */
export class EmailAiRequestContext {
  private messageId: string | null = null;
  private routes: EmailAiRoutes = { translate: null, summarize: null };
  private generation = { translate: 0, summarize: 0 };
  private pending = { translate: false, summarize: false };

  synchronize(messageId: string | null, routes: EmailAiRoutes): EmailAiAction[] {
    const changed: EmailAiAction[] = [];
    for (const action of emailAiActions) {
      if (this.messageId !== messageId || !sameEmailAiRoute(this.routes[action], routes[action])) {
        this.dismiss(action);
        changed.push(action);
      }
    }
    this.messageId = messageId;
    this.routes = routes;
    return changed;
  }
  begin(action: EmailAiAction, expected: EmailAiRoute | null = this.routes[action]): EmailAiTicket | null {
    const route = this.routes[action];
    if (!this.messageId || !route || this.pending[action] || !sameEmailAiRoute(expected, route)) return null;
    this.pending[action] = true;
    return { ...route, action, messageId: this.messageId, generation: ++this.generation[action] };
  }
  matches(ticket: EmailAiTicket, result?: EmailAiResult): boolean {
    if (ticket.messageId !== this.messageId || ticket.generation !== this.generation[ticket.action]
      || !sameEmailAiRoute(ticket, this.routes[ticket.action])) return false;
    if (result === undefined) return true;
    return result?.message_id === ticket.messageId && result.action === ticket.action
      && result.configuration_version === ticket.version
      && result.provider_id === ticket.provider_id && result.model === ticket.model
      && result.endpoint_host === endpointHost(ticket.endpoint);
  }
  finish(ticket: EmailAiTicket): boolean {
    if (!this.isPending(ticket)) return false;
    this.pending[ticket.action] = false;
    return true;
  }
  isPending(ticket: EmailAiTicket): boolean {
    return this.pending[ticket.action] && this.matches(ticket);
  }
  dismiss(action: EmailAiAction) {
    ++this.generation[action];
    this.pending[action] = false;
  }
}
