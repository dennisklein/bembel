// One `aria-live=polite` region for command results, new findings and
// updates. A new `stop` finding goes to `role=alert`.
// See `design/screens#accessibility`.

class Live {
  polite = $state('');
  alert = $state('');
  private count = 0;

  /** Says a text in the polite region. It never moves the focus. */
  say(text: string): void {
    // A changed text makes screen readers speak the same message again.
    this.count++;
    this.polite = this.count % 2 ? text : `${text}\u200b`;
  }

  /** Says a text in the alert region. */
  shout(text: string): void {
    this.count++;
    this.alert = this.count % 2 ? text : `${text}\u200b`;
  }
}

export const live = new Live();

/** Speaks the findings of a command result. */
export function announceFindings(findings: { added: { level: string; message: string }[]; cleared: unknown[] }): void {
  const stop = findings.added.filter((f) => f.level === 'stop');
  if (stop.length) live.shout(`New stop finding: ${stop.map((f) => f.message).join('; ')}`);
  const other = findings.added.filter((f) => f.level !== 'stop');
  const parts: string[] = [];
  if (other.length) parts.push(`${other.length} new finding${other.length > 1 ? 's' : ''}: ${other.map((f) => f.message).join('; ')}`);
  if (findings.cleared.length) parts.push(`${findings.cleared.length} cleared`);
  if (parts.length) live.say(parts.join('. '));
}
