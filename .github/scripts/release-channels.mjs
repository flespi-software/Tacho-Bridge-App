#!/usr/bin/env node
// Decides which update channels the version being released may move.
// A re-run of an older run (after a newer push already released) must not
// send either channel back to the older version:
//
//   beta    the rolling `updater-beta` manifest, newest build of any kind
//   latest  the release GitHub marks "latest", read by the stable channel
//
// The same version is allowed again: a re-run replaces its binaries, and the
// manifests must carry the signatures of the new files.
// Usage: node release-channels.mjs <version> <beta-channel version|""> <latest release tag|"">
// Prints `beta=true|false` and `latest=true|false`, appended to
// $GITHUB_OUTPUT when it is set.
import { appendFileSync } from 'node:fs';

// Semantic Versioning 2.0 precedence: the numeric core first, then a version
// without a pre-release part above one with it, then the pre-release parts
// one by one (numbers numerically and below words, words in ASCII order).
export function compareVersions(a, b) {
  const parse = (v) => {
    const s = v.replace(/^v/, '').split('+')[0];
    const dash = s.indexOf('-');
    const core = (dash < 0 ? s : s.slice(0, dash)).split('.').map(Number);
    const pre = dash < 0 ? [] : s.slice(dash + 1).split('.');
    if (core.length !== 3 || core.some((n) => !Number.isInteger(n))) {
      throw new Error(`not a version: ${v}`);
    }
    return { core, pre };
  };
  const x = parse(a);
  const y = parse(b);
  for (let i = 0; i < 3; i++) {
    if (x.core[i] !== y.core[i]) return x.core[i] < y.core[i] ? -1 : 1;
  }
  if (x.pre.length === 0 || y.pre.length === 0) {
    return (x.pre.length === 0) - (y.pre.length === 0);
  }
  const numeric = /^\d+$/;
  for (let i = 0; i < Math.min(x.pre.length, y.pre.length); i++) {
    const p = x.pre[i];
    const q = y.pre[i];
    if (p === q) continue;
    if (numeric.test(p) && numeric.test(q)) return Number(p) < Number(q) ? -1 : 1;
    if (numeric.test(p) !== numeric.test(q)) return numeric.test(p) ? -1 : 1;
    return p < q ? -1 : 1;
  }
  return Math.sign(x.pre.length - y.pre.length);
}

export function channels(version, beta, latest) {
  const notOlder = (current) => !current || compareVersions(version, current) >= 0;
  return {
    beta: notOlder(beta),
    // Pre-releases are never "latest": GitHub refuses it, and the stable
    // channel must not see them.
    latest: !version.includes('-') && notOlder(latest),
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const [version, beta = '', latest = ''] = process.argv.slice(2);
  if (!version) {
    throw new Error('usage: release-channels.mjs <version> <beta version> <latest tag>');
  }
  const result = channels(version, beta, latest);
  console.log(
    `${version}: beta channel ${beta || '(none)'} -> ${result.beta ? 'update' : 'keep'}, ` +
      `latest release ${latest || '(none)'} -> ${result.latest ? 'update' : 'keep'}`,
  );
  const lines = `beta=${result.beta}\nlatest=${result.latest}\n`;
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, lines);
  else process.stdout.write(lines);
}
