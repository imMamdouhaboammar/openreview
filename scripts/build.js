#!/usr/bin/env node
/** @license MIT · OpenReview Build Script */
import { chmodSync, cpSync, existsSync, mkdirSync, readdirSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { makeCopyFilter, missingFiles } from '../bin/skill-copy-filter.js';

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);
const rootDir = join(__dirname, '..');
const distDir = join(rootDir, 'dist');

console.log('[OpenReview] Assembling production distribution bundle in dist/...');

// 1. Clean dist
if (existsSync(distDir)) {
  rmSync(distDir, { recursive: true, force: true });
}
mkdirSync(distDir, { recursive: true });

// 2. Copy CLI and postinstall scripts to dist
cpSync(join(rootDir, 'bin', 'cli.js'), join(distDir, 'cli.js'));
cpSync(join(rootDir, 'bin', 'postinstall.js'), join(distDir, 'postinstall.js'));
cpSync(join(rootDir, 'bin', 'skill-copy-filter.js'), join(distDir, 'skill-copy-filter.js'));
chmodSync(join(distDir, 'cli.js'), 0o755);
chmodSync(join(distDir, 'postinstall.js'), 0o755);

const skillsRoot = join(rootDir, 'skills');
const filter = makeCopyFilter(skillsRoot, ['.git', 'target', 'node_modules', '.DS_Store', '__pycache__']);

// 3. Copy bundled skills to dist/skills for direct offline registration
if (existsSync(skillsRoot)) {
  mkdirSync(join(distDir, 'skills'), { recursive: true });
  cpSync(skillsRoot, join(distDir, 'skills'), { recursive: true, filter });

  // Report success only after every bundled skill's mandatory artifact is in dist.
  const missing = readdirSync(skillsRoot, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && existsSync(join(skillsRoot, entry.name, 'SKILL.md')))
    .flatMap((entry) => missingFiles(join(distDir, 'skills', entry.name), ['SKILL.md']).map(() => `${entry.name}/SKILL.md`));
  if (missing.length > 0) {
    console.error(`[OpenReview] Build failed: mandatory skill artifacts missing from dist: ${missing.join(', ')}`);
    process.exit(1);
  }
}

console.log('[OpenReview] Distribution bundle assembled successfully in dist/.');
