import { describe, expect, it } from 'vitest';
import { formatValue, inputText, parseInput, shortId } from './values';

describe('values', () => {
  it('formats units, booleans, quantities and refs', () => {
    expect(formatValue({ from: 12, to: 15, face: 'front' }, { type: 'units' })).toBe('U12–U15 front');
    expect(formatValue({ from: 3, to: 3 }, { type: 'units' })).toBe('U3');
    expect(formatValue(true, { type: 'boolean' })).toBe('Yes');
    expect(formatValue({ value: '2.4', unit: 'kW' }, { type: 'quantity' })).toBe('2.4 kW');
    expect(formatValue('example/phy:rack/01JF3Y00000000000000000003', { type: 'ref' })).toBe('rack …000003');
    expect(formatValue(undefined)).toBe('');
    expect(formatValue({ from: 11, to: 11 })).toBe('U11');
    expect(formatValue({ value: '3', unit: 'kW' })).toBe('3 kW');
    expect(formatValue({ from: 1, to: 2, x: 3 })).toBe('{"from":1,"to":2,"x":3}');
  });

  it('parses input by field type', () => {
    expect(parseInput('42', { type: 'integer' })).toEqual({ ok: true, value: 42 });
    expect(parseInput('4.2', { type: 'integer' })).toMatchObject({ ok: false });
    expect(parseInput('61', { type: 'integer', max: 60 })).toEqual({ ok: false, message: 'Enter 60 or less.' });
    expect(parseInput('12-15 rear', { type: 'units' })).toEqual({ ok: true, value: { from: 12, to: 15, face: 'rear' } });
    expect(parseInput('15-12', { type: 'units' })).toMatchObject({ ok: false });
    expect(parseInput('2.4', { type: 'quantity', unit: 'kW' })).toEqual({ ok: true, value: { value: '2.4', unit: 'kW' } });
    expect(parseInput('yes', { type: 'boolean' })).toEqual({ ok: true, value: true });
    expect(parseInput('a, b, a', { type: 'set' })).toEqual({ ok: true, value: ['a', 'b'] });
    expect(parseInput('ftp://example.org', { type: 'url' })).toMatchObject({ ok: false });
    expect(parseInput('2026-03-02T10:00', { type: 'timestamp' })).toEqual({ ok: true, value: '2026-03-02T10:00:00Z' });
    expect(parseInput('ab', { type: 'string', pattern: '^[a-z]+-\\d+$' })).toMatchObject({ ok: false });
    expect(parseInput('  ', { type: 'string' })).toEqual({ ok: true, value: undefined });
  });

  it('gives the edit text of a value', () => {
    expect(inputText({ from: 1, to: 2 }, { type: 'units' })).toBe('1-2');
    expect(inputText(['a', 'b'], { type: 'set' })).toBe('a, b');
  });

  it('shortens a thing id', () => {
    expect(shortId('not an id')).toBe('not an id');
  });
});
