/** @license MIT · Shared skill-copy filter (issue #66) */
import { existsSync } from 'node:fs';
import { join, relative, sep } from 'node:path';

// Exclusion is decided by exact components of the path relative to the copy
// root, never by substrings of the absolute path: an npm-installed source
// always lives under a "node_modules" ancestor, and a checkout directory may
// legitimately contain "target" or ".git" in its name.
export function makeCopyFilter(sourceRoot, excludedComponents) {
  return (candidate) => {
    const rel = relative(sourceRoot, candidate);
    if (rel === '') return true;
    return !rel.split(sep).some((part) => excludedComponents.includes(part));
  };
}

// Names from `files` that are absent under `root`; callers report success
// only when this returns an empty list for the mandatory artifacts.
export function missingFiles(root, files) {
  return files.filter((file) => !existsSync(join(root, file)));
}
