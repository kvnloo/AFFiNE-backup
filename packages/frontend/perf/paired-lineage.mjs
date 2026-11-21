import { execFileSync, spawnSync } from 'node:child_process';
import { appendFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const workflowPath = new URL('../../../.github/workflows/native-playground.yml', import.meta.url);
const gitTimeoutMs = 10_000;

export function readNativeUiPaths(workflow = readFileSync(workflowPath, 'utf8')) {
  const lines = workflow.split(/\r?\n/);
  const index = lines.findIndex(line => /^ +native-ui:[ \t]*$/.test(line));
  if (index === -1) throw new Error('Cannot find the native-ui path list.');
  const indent = /^ +/.exec(lines[index])[0];
  const patterns = [];
  for (const line of lines.slice(index + 1)) {
    const content = line.trim();
    if (!content || content.startsWith('#')) continue;
    if (!line.startsWith(`${indent} `)) break;
    const entry = /^- '([^']+)'$/.exec(content);
    if (!entry) throw new Error('Cannot read a native-ui path entry.');
    patterns.push(entry[1]);
  }
  if (!patterns.length) throw new Error('The native-ui path list is empty.');
  return patterns;
}

export function compatibleParents(cwd) {
  const gitOptions = { cwd, encoding: 'utf8', timeout: gitTimeoutMs, killSignal: 'SIGKILL' };
  const git = args => execFileSync('git', args, gitOptions).trim();
  // Read the raw parent list so a shallow boundary cannot look like a root.
  const commit = git(['cat-file', 'commit', 'HEAD']).split('\n\n', 1)[0];
  const parent = /^parent ([0-9a-f]{40})$/m.exec(commit)?.[1];
  if (!parent) return [];
  const pathspecs = readNativeUiPaths().map(pattern => `:(top,glob)${pattern}`);
  const ancestors = git(['rev-list', '--first-parent', '--max-count=6', parent]).split('\n');
  return ancestors.filter(ancestor => {
    if (ancestor === parent) return true;
    const diff = spawnSync('git', [
      'diff', '--quiet', '--no-ext-diff', '--no-textconv', ancestor, parent, '--', ...pathspecs,
    ], gitOptions);
    if (diff.status === 0) return true;
    if (diff.status === 1) return false;
    throw new Error(diff.error?.message || diff.stderr || 'Cannot compare parent inputs.');
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const parents = compatibleParents(process.cwd());
    appendFileSync(process.env.GITHUB_OUTPUT, `parent_commits=${JSON.stringify(parents)}\n`);
  } catch (error) {
    console.error(`::warning::Cannot resolve compatible parent commits. ${error.message}`);
    process.exitCode = 1;
  }
}
