import { describe, expect, test } from 'vitest';
import { nextZoomPercent } from './zoom';

describe('preview zoom steps', () => {
  test('uses the actual fitted scale rather than assuming 100 percent', () => {
    expect(nextZoomPercent(42, -1, 200)).toBe(25);
    expect(nextZoomPercent(42, 1, 200)).toBe(50);
    expect(nextZoomPercent(124, -1, 200)).toBe(100);
    expect(nextZoomPercent(124, 1, 200)).toBe(125);
  });
  test('steps to the adjacent percentage from a fixed zoom', () => {
    expect(nextZoomPercent(100, -1, 200)).toBe(75);
    expect(nextZoomPercent(100, 1, 200)).toBe(125);
    expect(nextZoomPercent(150, -1, 300)).toBe(125);
    expect(nextZoomPercent(150, 1, 300)).toBe(175);
  });
  test('respects the supported limits for each viewer', () => {
    expect(nextZoomPercent(12, 1, 200)).toBe(25);
    expect(nextZoomPercent(25, -1, 200)).toBe(25);
    expect(nextZoomPercent(200, 1, 200)).toBe(200);
    expect(nextZoomPercent(360, -1, 300)).toBe(300);
  });
});
