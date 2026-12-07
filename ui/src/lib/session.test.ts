import { describe, expect, it } from 'vitest';
import { durationMs, IdleWatch, loginHref, WARN_BEFORE_MS } from './session.svelte';

describe('session', () => {
  it('reads ISO 8601 durations', () => {
    expect(durationMs('PT8H')).toBe(8 * 3600_000);
    expect(durationMs('PT30M')).toBe(30 * 60_000);
    expect(durationMs('P1DT1H')).toBe(25 * 3600_000);
    expect(durationMs('PT')).toBeNull();
    expect(durationMs('eight hours')).toBeNull();
    expect(durationMs(undefined)).toBeNull();
  });

  it('warns 2 minutes before the idle end and ends after it', () => {
    const watch = new IdleWatch({ idleMs: 10 * 60_000, now: 0 });
    expect(watch.state(0)).toBe('ok');
    expect(watch.state(10 * 60_000 - WARN_BEFORE_MS - 1)).toBe('ok');
    expect(watch.state(10 * 60_000 - WARN_BEFORE_MS)).toBe('warn');
    expect(watch.state(10 * 60_000)).toBe('ended');
  });

  it('each answer moves the idle end; the total end stays', () => {
    const watch = new IdleWatch({ idleMs: 10 * 60_000, totalEnd: 15 * 60_000, now: 0 });
    watch.touch(9 * 60_000);
    expect(watch.state(10 * 60_000)).toBe('ok');
    expect(watch.end()).toBe(15 * 60_000);
    expect(watch.state(13 * 60_000)).toBe('warn');
  });

  it('builds the login path with the page to come back to', () => {
    expect(loginHref('/spaces/phy?context=main')).toBe('/auth/login?return_to=%2Fspaces%2Fphy%3Fcontext%3Dmain');
  });
});
