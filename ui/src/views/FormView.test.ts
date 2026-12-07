import { render, screen, within } from '@testing-library/svelte';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { decls, ids, records, uses } from '../../tests/fixtures';
import { fakeEditor } from '../../tests/fake-editor';
import { api } from '../lib/api/ops';
import { aspectsOf, listValues } from '../lib/words';
import FormView from './FormView.svelte';

const phy = decls.phy;
const device = phy.find((d) => d.name === 'physical/device')!;
const srv1 = records().find((r) => r.id === ids.srv1)!;

function setup(extra: Record<string, unknown> = {}, editor = fakeEditor()) {
  const user = userEvent.setup();
  const view = render(FormView, {
    record: srv1,
    kind: device,
    aspects: aspectsOf('physical/device', phy),
    use: uses,
    space: 'phy',
    editor,
    lists: listValues(phy),
    heading: 'Record in phy',
    ...extra,
  });
  return { user, editor, ...view };
}

describe('FormView', () => {
  it('has one fieldset per kind and aspect, with labels', () => {
    setup();
    expect(screen.getByRole('form', { name: 'Record in phy' })).toBeInTheDocument();
    expect(screen.getByRole('group', { name: 'Device' })).toBeInTheDocument();
    expect(screen.getByRole('group', { name: 'Ops/monitoring' })).toBeInTheDocument();
    expect(screen.getByRole('textbox', { name: 'Name (required)' })).toHaveValue('srv-01');
    expect(screen.getByRole('combobox', { name: 'Role' })).toHaveValue('server');
    expect(screen.getByLabelText('Check')).toHaveValue('ping');
  });

  it('folds rarely filled fields', () => {
    setup();
    const folded = screen.getByText('Rarely filled fields (1)').closest('details')!;
    expect(within(folded).getByLabelText('Serial')).toBeInTheDocument();
  });

  it('shows computed fields as output', () => {
    setup();
    const power = screen.getByText('Power').closest<HTMLElement>('.field')!;
    expect(within(power).queryByRole('textbox')).toBeNull();
    expect(power).toHaveTextContent('Computed.');
  });

  it('sends only changed fields with expect_seq', async () => {
    const { user, editor } = setup();
    const name = screen.getByRole('textbox', { name: 'Name (required)' });
    await user.clear(name);
    await user.type(name, 'srv-01a');
    await user.clear(screen.getByLabelText('Check'));
    await user.click(screen.getByRole('button', { name: 'Save' }));
    expect(editor.batches).toEqual([
      [
        {
          op: 'record.update',
          thing: ids.srv1,
          expect_seq: 7,
          set: { 'physical/device.name': 'srv-01a' },
          unset: ['ops/monitoring.check'],
        },
      ],
    ]);
  });

  it('shows an error summary that links to the field', async () => {
    const { user, editor } = setup();
    const position = screen.getByLabelText('Position');
    await user.clear(position);
    await user.type(position, '9-3');
    await user.click(screen.getByRole('button', { name: 'Save' }));
    expect(editor.batches).toEqual([]);
    const summary = screen.getByRole('heading', { name: 'There is a problem' }).parentElement!;
    const link = within(summary).getByRole('link', { name: 'Position: The last unit is below the first unit.' });
    expect(position).toHaveAttribute('aria-invalid', 'true');
    await user.click(link);
    expect(position).toHaveFocus();
  });

  it('maps server errors to fields', async () => {
    const { ApiProblem } = await import('../lib/api/client');
    const editor = fakeEditor();
    editor.submit = vi.fn(async () => {
      throw new ApiProblem({
        type: 'about:blank',
        code: 'validation.failed',
        title: 'Validation failed',
        status: 422,
        errors: [{ pointer: '/commands/0/set/physical~1device.serial', message: 'The serial is taken.' }],
      });
    });
    const { user } = setup({}, editor);
    await user.type(screen.getByLabelText('Serial'), 'SN1');
    await user.click(screen.getByRole('button', { name: 'Save' }));
    expect(await screen.findByRole('link', { name: 'Serial: The serial is taken.' })).toBeInTheDocument();
  });

  it('creates a sketch record', async () => {
    const onsaved = vi.fn();
    const { user, editor } = setup({ record: null, onsaved });
    await user.type(screen.getByRole('textbox', { name: 'Name (required)' }), 'srv-03');
    await user.click(screen.getByRole('checkbox', { name: /Sketch/ }));
    await user.click(screen.getByRole('button', { name: 'Create' }));
    expect(editor.batches).toEqual([
      [{ op: 'record.create', kind: 'physical/device', set: { 'physical/device.name': 'srv-03' }, sketch: true }],
    ]);
    expect(onsaved).toHaveBeenCalled();
  });

  it('offers to adopt an observed value that differs', async () => {
    const { user, editor } = setup();
    expect(screen.getByText(/Observed: 1\.3 \(inventory/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Adopt the observed value of Firmware' }));
    expect(editor.batches).toEqual([[{ op: 'record.adopt', thing: ids.srv1, field: 'physical/device.firmware' }]]);
  });

  it('resolves a conflict', async () => {
    const { user, editor } = setup({
      conflicts: [{ type: 'field.both-changed', thing: ids.srv1, path: 'physical/device.serial', ours: 'A', theirs: 'B' }],
    });
    const serial = screen.getByLabelText('Serial');
    expect(serial).toHaveAccessibleDescription(/Ours: A; theirs: B\./);
    await user.click(screen.getByRole('button', { name: 'Take theirs' }));
    expect(editor.batches).toEqual([
      [{ op: 'conflict.resolve', thing: ids.srv1, path: 'physical/device.serial', take: 'theirs' }],
    ]);
  });

  it('is read only with the hint when the context does not allow edits', () => {
    setup({}, fakeEditor({ mode: 'read-only', reason: 'as-of', hint: 'Read only: the page shows 2026-01-01T00:00:00Z.' }));
    expect(screen.getByText('Read only: the page shows 2026-01-01T00:00:00Z.')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Save' })).toBeNull();
    expect(screen.queryByRole('textbox')).toBeNull();
  });

  it('shows only the gap to a profile', () => {
    setup({
      gap: {
        profile: 'physical/ready',
        passes: false,
        missing: ['physical/device.serial'],
        failing: [],
        sketch: false,
        estimates: [],
      },
    });
    expect(screen.getByText('Warning: gap to physical/ready')).toBeInTheDocument();
    expect(screen.getAllByRole('textbox')).toHaveLength(1);
    expect(screen.getByLabelText('Serial')).toBeInTheDocument();
  });

  describe('ref picker', () => {
    afterEach(() => {
      vi.restoreAllMocks();
    });

    function fakeSearch() {
      return vi.spyOn(api, 'search').mockResolvedValue({
        items: [
          { thing: ids.rack, space: 'phy', kind: 'physical/rack', matches: [{ field: 'physical/rack.name', value: 'Rack A1' }] },
          { thing: ids.srv2, space: 'phy', kind: 'physical/device', matches: [{ field: 'physical/device.name', value: 'Rack-side srv' }] },
          { thing: ids.rack2, space: 'phy', kind: 'physical/rack', matches: [{ field: 'physical/rack.name', value: 'Rack A2' }] },
        ],
        next_page_token: null,
      });
    }

    it('searches the target kind and takes a record with the keyboard', async () => {
      const search = fakeSearch();
      const { user, editor } = setup({ names: (id: string) => (id === ids.rack ? 'Rack A1' : undefined) });
      const rack = screen.getByRole('combobox', { name: 'Rack' });
      expect(rack).toHaveValue(ids.rack);
      expect(rack).toHaveAccessibleDescription(/Record: Rack A1/);
      await user.clear(rack);
      await user.type(rack, 'rack');
      const list = await screen.findByRole('listbox', { name: 'Records of physical/rack' });
      expect(search).toHaveBeenCalledWith('rack', undefined, { page_size: 50 });
      expect(within(list).getAllByRole('option').map((o) => o.textContent?.trim().split(' ')[0])).toEqual(['Rack', 'Rack']);
      expect(rack).toHaveAttribute('aria-expanded', 'true');
      await user.keyboard('{ArrowDown}{ArrowDown}');
      expect(within(list).getAllByRole('option')[1]).toHaveAttribute('aria-selected', 'true');
      await user.keyboard('{Enter}');
      expect(rack).toHaveValue(ids.rack2);
      expect(rack).toHaveAttribute('aria-expanded', 'false');
      expect(rack).toHaveAccessibleDescription(/Record: Rack A2/);
      await user.click(screen.getByRole('button', { name: 'Save' }));
      expect(editor.batches).toEqual([
        [{ op: 'record.update', thing: ids.srv1, expect_seq: 7, set: { 'physical/device.rack': ids.rack2 } }],
      ]);
    });

    it('takes a pasted thing id without a search', async () => {
      const search = fakeSearch();
      const { user, editor } = setup();
      const rack = screen.getByRole('combobox', { name: 'Rack' });
      await user.clear(rack);
      await user.click(rack);
      await user.paste(ids.rack2);
      await user.click(screen.getByRole('button', { name: 'Save' }));
      expect(search).not.toHaveBeenCalled();
      expect(editor.batches).toEqual([
        [{ op: 'record.update', thing: ids.srv1, expect_seq: 7, set: { 'physical/device.rack': ids.rack2 } }],
      ]);
    });

    it('closes the list with Escape and refuses a text that is not an id', async () => {
      fakeSearch();
      const { user, editor } = setup();
      const rack = screen.getByRole('combobox', { name: 'Rack' });
      await user.clear(rack);
      await user.type(rack, 'rack');
      await screen.findByRole('listbox', { name: 'Records of physical/rack' });
      await user.keyboard('{Escape}');
      expect(rack).toHaveAttribute('aria-expanded', 'false');
      await user.click(screen.getByRole('button', { name: 'Save' }));
      expect(editor.batches).toEqual([]);
      expect(screen.getByRole('link', { name: 'Rack: Choose a record from the list, or paste a thing id.' })).toBeInTheDocument();
    });
  });
});
