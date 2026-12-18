const reports = new Map([
  ['.github/workflows/code-coverage.yml', 'coverage-code'],
  ['.github/workflows/doc-coverage.yml', 'coverage-docs'],
  ['.github/workflows/docs.yml', 'book'],
]);

module.exports = async function resolveReportTarget({github, context, core}) {
  const run = context.payload.workflow_run;
  const report = reports.get(run.path);
  if (!report) throw new Error('Unexpected report workflow path');

  let prefix = 'main';
  if (run.event === 'pull_request') {
    // GitHub often leaves workflow_run.pull_requests empty for fork PRs.
    const owner = run.head_repository.full_name.split('/')[0];
    const pulls = await github.paginate(github.rest.pulls.list, {
      ...context.repo, state: 'open', head: owner + ':' + run.head_branch, per_page: 100
    });
    const associated = run.pull_requests.map(pr => pr.number);
    const matches = pulls.filter(pr =>
      pr.head.repo?.id === run.head_repository.id && pr.head.ref === run.head_branch &&
      pr.head.sha === run.head_sha && (!associated.length || associated.includes(pr.number))
    );
    if (matches.length !== 1) {
      core.notice('No unique open PR at the revision that produced this report. Skipping publication.');
      return;
    }
    const pr = matches[0].number;
    core.setOutput('pr', pr);
    prefix = 'pr/' + pr;
  }
  core.setOutput('report', report);
  core.setOutput('folder', prefix + '/' + report);
};
