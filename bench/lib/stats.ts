// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

export function median(xs: number[]): number {
  const s = [...xs].sort((a, b) => a - b);
  const mid = Math.floor(s.length / 2);
  return s.length % 2 ? (s[mid] ?? NaN) : ((s[mid - 1] ?? NaN) + (s[mid] ?? NaN)) / 2;
}

export function percentile(xs: number[], p: number): number {
  const s = [...xs].sort((a, b) => a - b);
  return s[Math.max(0, Math.min(s.length - 1, Math.ceil((p / 100) * s.length) - 1))] ?? NaN;
}

/** The change of `ys` per unit of `xs`, by least squares. */
export function slope(xs: number[], ys: number[]): number {
  const n = xs.length;
  if (n < 2) return NaN;
  const mx = xs.reduce((a, b) => a + b, 0) / n;
  const my = ys.reduce((a, b) => a + b, 0) / n;
  const den = xs.reduce((a, x) => a + (x - mx) ** 2, 0);
  return den === 0 ? NaN : xs.reduce((a, x, i) => a + (x - mx) * ((ys[i] ?? 0) - my), 0) / den;
}

/** Two-sided 95 % points of Student's t by degrees of freedom. */
const T95: [number, number][] = [[1, 12.71], [2, 4.3], [3, 3.18], [4, 2.78], [5, 2.57], [6, 2.45], [8, 2.31], [10, 2.23], [15, 2.13], [20, 2.09], [30, 2.04], [60, 2]];

/**
 * The slope with the half width of its 95 % interval. Samples of one process in time are not independent (what one is
 * above the line, the next tends to be too): their number is taken as the smaller one that the lag-1 correlation of the
 * residuals leaves, which widens the interval.
 */
export function slopeInterval(xs: number[], ys: number[]): { slope: number; half: number } {
  const n = xs.length;
  const b = slope(xs, ys);
  if (n < 3 || !Number.isFinite(b)) return { slope: b, half: NaN };
  const mx = xs.reduce((a, x) => a + x, 0) / n;
  const my = ys.reduce((a, y) => a + y, 0) / n;
  const residuals = xs.map((x, i) => (ys[i] ?? 0) - my - b * (x - mx));
  const sse = residuals.reduce((a, r) => a + r * r, 0);
  const sxx = xs.reduce((a, x) => a + (x - mx) ** 2, 0);
  if (sse === 0) return { slope: b, half: 0 };
  const lag = Math.max(0, Math.min(0.99, residuals.slice(1).reduce((a, r, i) => a + r * residuals[i]!, 0) / sse));
  const effective = Math.max(3, (n * (1 - lag)) / (1 + lag));
  const t = [...T95].reverse().find(([df]) => df <= effective - 2)?.[1] ?? T95[0]![1];
  return { slope: b, half: t * Math.sqrt(sse / (effective - 2) / sxx) };
}
