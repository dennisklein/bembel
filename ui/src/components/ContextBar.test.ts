import { render, screen, waitFor } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vitest';
import type { BranchInfo, ChangeSetInfo, ContextInfo } from '../lib/context';
import ContextBar from './ContextBar.svelte';

const branch: BranchInfo = { id: 'br_01JF3Y00000000000000000101', space: 'phy', name: 'new-rack', state: 'open' };
const set: ChangeSetInfo = { id: 'cs_01JF3Y00000000000000000200', title: 'Rack refresh', state: 'open', branches: [] };
const options = () => Promise.resolve({ branches: [branch], changeSets: [set] });
const main: ContextInfo = { readAt: { context: { kind: 'main' }, asOf: null } };

describe('ContextBar', () => {
  it('shows main', () => {
    render(ContextBar, { info: main, options, onswitch: vi.fn() });
    expect(screen.getByRole('region', { name: 'Context' })).toBeInTheDocument();
    expect(screen.getByTestId('context-kind')).toHaveTextContent('Main');
    expect(screen.getByRole('button', { name: 'Switch context, now Main' })).toBeInTheDocument();
  });

  it('shows a branch with its state', () => {
    render(ContextBar, {
      info: { readAt: { context: { kind: 'branch', id: branch.id }, asOf: null }, branch },
      options,
      onswitch: vi.fn(),
    });
    expect(screen.getByTestId('context-kind')).toHaveTextContent('Branch');
    expect(screen.getByText('new-rack')).toBeInTheDocument();
    expect(screen.getByText('open')).toBeInTheDocument();
  });

  it('marks an as_of view as read only', () => {
    render(ContextBar, { info: { readAt: { context: { kind: 'main' }, asOf: '2026-01-01T00:00:00Z' } }, options, onswitch: vi.fn() });
    expect(screen.getByText('2026-01-01T00:00:00Z')).toHaveAttribute('datetime', '2026-01-01T00:00:00Z');
    expect(screen.getByText(/read only/)).toBeInTheDocument();
  });

  it('switches to a branch from the dialog', async () => {
    const user = userEvent.setup();
    const onswitch = vi.fn();
    render(ContextBar, { info: main, options, onswitch });
    await user.click(screen.getByRole('button', { name: /^Switch context/ }));
    const dialog = screen.getByRole('dialog', { name: 'Switch the context' });
    expect(dialog).toBeInTheDocument();
    await user.click(await screen.findByRole('radio', { name: /new-rack/ }));
    await user.click(screen.getByRole('button', { name: 'Switch' }));
    expect(onswitch).toHaveBeenCalledWith({ context: { kind: 'branch', id: branch.id }, asOf: null });
  });

  it('switches to main as of a time', async () => {
    const user = userEvent.setup();
    const onswitch = vi.fn();
    render(ContextBar, { info: main, options, onswitch });
    await user.click(screen.getByRole('button', { name: /^Switch context/ }));
    await screen.findByRole('radio', { name: /Rack refresh/ });
    const input = screen.getByLabelText('As of (UTC, main only)');
    await user.type(input, '2026-01-02T03:04');
    await user.click(screen.getByRole('button', { name: 'Switch' }));
    expect(onswitch).toHaveBeenCalledWith({ context: { kind: 'main' }, asOf: '2026-01-02T03:04:00Z' });
  });

  it('refuses as_of with a branch', async () => {
    const user = userEvent.setup();
    const onswitch = vi.fn();
    render(ContextBar, { info: main, options, onswitch });
    await user.click(screen.getByRole('button', { name: /^Switch context/ }));
    await user.click(await screen.findByRole('radio', { name: /new-rack/ }));
    await user.type(screen.getByLabelText('As of (UTC, main only)'), '2026-01-02T03:04');
    await user.click(screen.getByRole('button', { name: 'Switch' }));
    expect(onswitch).not.toHaveBeenCalled();
    expect(screen.getByText('As of works on main only.')).toBeInTheDocument();
    expect(screen.getByLabelText('As of (UTC, main only)')).toHaveAttribute('aria-invalid', 'true');
  });

  it('shows the notice of a stale context and dismisses it', async () => {
    const user = userEvent.setup();
    const ondismiss = vi.fn();
    render(ContextBar, {
      info: main,
      notice: 'The branch old-work is joined. The page shows main.',
      ondismiss,
      options,
      onswitch: vi.fn(),
    });
    expect(screen.getByRole('status')).toHaveTextContent('The branch old-work is joined. The page shows main.');
    await user.click(screen.getByRole('button', { name: 'Dismiss' }));
    expect(ondismiss).toHaveBeenCalled();
  });

  it('still offers main when the lists cannot be read', async () => {
    const user = userEvent.setup();
    render(ContextBar, { info: main, options: () => Promise.reject(new Error('down')), onswitch: vi.fn() });
    await user.click(screen.getByRole('button', { name: /^Switch context/ }));
    await waitFor(() => expect(screen.getByText('The branches and change sets cannot be read.')).toBeInTheDocument());
    expect(screen.getByRole('radio', { name: 'Main' })).toBeChecked();
  });
});
