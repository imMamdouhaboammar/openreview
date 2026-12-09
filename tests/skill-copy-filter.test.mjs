/** @license MIT · Regression tests for issue #66: copy filters must match
 * relative path components, never substrings of the absolute source path. */
import assert from 'node:assert/strict';
import { cpSync, existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { makeCopyFilter, missingFiles } from '../bin/skill-copy-filter.js';
import { makeCopyFilter as makeDeepDiggerFilter } from '../skills/deep-digger/bin/skill-copy-filter.js';

function fixture(t, rootParts) {
  const base = join(tmpdir(), `or66-${process.pid}-${Math.random().toString(36).slice(2)}`);
  const src = join(base, ...rootParts);
  mkdirSync(src, { recursive: true });
  t.after(() => rmSync(base, { recursive: true, force: true }));
  return { base, src };
}

function write(root, rel, content = 'x') {
  mkdirSync(join(root, rel, '..'), { recursive: true });
  writeFileSync(join(root, rel), content);
}

test('npm-style root under node_modules copies SKILL.md and engine files', (t) => {
  const { src } = fixture(t, ['node_modules', 'openreview', 'dist', 'skills', 'openreview']);
  write(src, 'SKILL.md');
  write(src, join('scripts', 'engine.py'));
  const dest = join(src, '..', '..', '..', '..', 'dest');
  cpSync(src, dest, { recursive: true, filter: makeCopyFilter(src, ['.git', 'node_modules', 'target']) });
  assert.equal(existsSync(join(dest, 'SKILL.md')), true);
  assert.equal(existsSync(join(dest, 'scripts', 'engine.py')), true);
  assert.deepEqual(missingFiles(dest, ['SKILL.md']), []);
});

test('checkout names containing "target" and names merely containing excluded substrings still copy', (t) => {
  const { src } = fixture(t, ['target-checkout', 'skills', 'openreview']);
  write(src, 'SKILL.md');
  write(src, 'targeting-notes.md');
  write(src, join('.github', 'workflows', 'ci.yml'));
  const dest = join(src, '..', '..', 'dest');
  const filter = makeCopyFilter(src, ['.git', 'target', 'node_modules', '.DS_Store', '__pycache__']);
  cpSync(src, dest, { recursive: true, filter });
  assert.equal(existsSync(join(dest, 'SKILL.md')), true);
  assert.equal(existsSync(join(dest, 'targeting-notes.md')), true);
  assert.equal(existsSync(join(dest, '.github', 'workflows', 'ci.yml')), true);
});

test('excluded descendant directories are omitted, siblings are kept', (t) => {
  const { src } = fixture(t, ['plain', 'skill']);
  write(src, 'SKILL.md');
  write(src, join('node_modules', 'dep', 'index.js'));
  write(src, join('sub', 'target', 'out.bin'));
  write(src, join('.git', 'config'));
  write(src, join('sub', '__pycache__', 'mod.pyc'));
  write(src, join('sub', 'keep.txt'));
  const dest = join(src, '..', 'dest');
  const filter = makeCopyFilter(src, ['.git', 'target', 'node_modules', '.DS_Store', '__pycache__']);
  cpSync(src, dest, { recursive: true, filter });
  assert.equal(existsSync(join(dest, 'SKILL.md')), true);
  assert.equal(existsSync(join(dest, 'sub', 'keep.txt')), true);
  assert.equal(existsSync(join(dest, 'node_modules')), false);
  assert.equal(existsSync(join(dest, 'sub', 'target')), false);
  assert.equal(existsSync(join(dest, '.git')), false);
  assert.equal(existsSync(join(dest, 'sub', '__pycache__')), false);
});

test('deep-digger vendored filter: npm root copies engine, nested evals/cases/target omitted', (t) => {
  const { src } = fixture(t, ['node_modules', 'deep-digger', 'dist']);
  write(src, 'SKILL.md');
  write(src, join('scripts', 'deep_digger.py'));
  write(src, join('evals', 'test_cli.py'));
  write(src, join('cases', 'case.json'));
  write(src, join('rust', 'target', 'debug', 'bin'));
  write(src, join('rust', 'src', 'main.rs'));
  const dest = join(src, '..', '..', 'dest');
  const filter = makeDeepDiggerFilter(src, ['.git', 'node_modules', 'target', 'evals', 'cases', '__pycache__']);
  cpSync(src, dest, { recursive: true, filter });
  assert.equal(existsSync(join(dest, 'SKILL.md')), true);
  assert.equal(existsSync(join(dest, 'scripts', 'deep_digger.py')), true);
  assert.equal(existsSync(join(dest, 'rust', 'src', 'main.rs')), true);
  assert.equal(existsSync(join(dest, 'evals')), false);
  assert.equal(existsSync(join(dest, 'cases')), false);
  assert.equal(existsSync(join(dest, 'rust', 'target')), false);
  assert.deepEqual(missingFiles(dest, ['SKILL.md', join('scripts', 'deep_digger.py')]), []);
  assert.deepEqual(missingFiles(dest, ['SKILL.md', 'nope.txt']), ['nope.txt']);
});
