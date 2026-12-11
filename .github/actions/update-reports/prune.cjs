const {execFileSync} = require('node:child_process');

// Leave room below the 1 GB Pages limit for files added by the Pages build.
const budget = 900_000_000;

module.exports = async function prune({github, context, core, folder}) {
  const git = (...args) => execFileSync('git', ['-C', 'reports', ...args], {
    encoding: 'utf8', maxBuffer: 128 * 1024 * 1024,
  });
  // Count uncompressed bytes once per deployed path, including the staged replacement.
  const entries = git('ls-files', '-z', '--format=%(objectsize)%x09%(path)');
  const previews = new Map();
  let bytes = 0;
  for (const entry of entries.split('\0')) {
    if (!entry) continue;
    const tab = entry.indexOf('\t');
    const size = Number(entry.slice(0, tab));
    if (!Number.isSafeInteger(size)) throw new Error('Missing staged file size');
    bytes += size;
    const match = /^pr\/([1-9][0-9]*)\//.exec(entry.slice(tab + 1));
    if (match) previews.set(match[1], (previews.get(match[1]) ?? 0) + size);
  }
  core.info(`Staged reports site: ${bytes} bytes (budget ${budget}).`);
  if (bytes <= budget) return;

  const closed = [];
  for (const [number, size] of previews) {
    if (folder.startsWith(`pr/${number}/`)) continue;
    try {
      const {data: pr} = await github.rest.pulls.get({...context.repo, pull_number: Number(number)});
      if (pr.state === 'closed') closed.push({number, size, closedAt: pr.closed_at});
    } catch (error) {
      if (error.status !== 404) throw error;
      core.warning(`Keeping pr/${number}: GitHub returned 404 for the source PR.`);
    }
  }
  closed.sort((a, b) => a.closedAt.localeCompare(b.closedAt) || Number(a.number) - Number(b.number));
  const remove = [];
  for (const {number, size} of closed) {
    if (bytes <= budget) break;
    remove.push(`pr/${number}`);
    bytes -= size;
  }
  if (bytes > budget) {
    throw new Error(`Protected report files alone require ${bytes} bytes (budget ${budget}).`);
  }
  git('rm', '-qr', '--cached', '--', ...remove);
  core.info(`Pruned ${remove.join(', ')}. Site after pruning: ${bytes} bytes.`);
};
