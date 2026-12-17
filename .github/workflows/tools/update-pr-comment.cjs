const marker = '<!-- pr-reports -->';
const assignmentMarker = '<!-- pr-assignment -->';
const legacyReports = [
  '<!-- coverage-report -->', '<!-- coverage-code-report -->',
  '<!-- coverage-docs-report -->', '<!-- docs-book-report -->',
];

function assignmentNote(author) {
  return `Automatically assigned this pull request to @${author}.\n\n` +
    'If it makes more sense for someone else to own it, feel free to reassign it.';
}

// Each workflow supplies its own part and preserves the other, whichever runs first.
module.exports = async function updatePrComment({github, context, reports, author}) {
  if (!author && !reports?.trim()) throw new Error('No PR reports or assignment to publish');
  const issue = {...context.repo, issue_number: Number(process.env.PR_NUMBER)};
  const comments = await github.paginate(github.rest.issues.listComments, {...issue, per_page: 100});
  const matches = [];
  let previousReports, previousNote;
  for (const comment of comments) {
    if (comment.user?.login !== process.env.BOT || !comment.body) continue;
    const [first] = comment.body.split('\n', 1);
    if (first === marker) {
      const [summary, note] = comment.body.slice(marker.length).split(assignmentMarker);
      previousReports = summary.trim();
      if (note) previousNote = note.trim();
    } else if (legacyReports.includes(first)) {
      // Only the publisher has the current reports to replace these comments.
      if (!reports) continue;
    } else {
      // Only migrate standalone notes matching the original bot message exactly.
      const login = first.match(/@(\S+)\.$/)?.[1];
      if (!login || comment.body !== assignmentNote(login)) continue;
      previousNote = comment.body;
    }
    matches.push(comment.id);
  }

  const note = author ? assignmentNote(author) : previousNote;
  const body = [marker, reports?.trim() ?? previousReports, note && assignmentMarker, note]
    .filter(Boolean).join('\n\n');
  const current = matches.pop();
  if (current) {
    await github.rest.issues.updateComment({...context.repo, comment_id: current, body});
  } else {
    await github.rest.issues.createComment({...issue, body});
  }
  // Retire older bot comments only after the combined comment is in place.
  for (const comment_id of matches) {
    await github.rest.issues.deleteComment({...context.repo, comment_id});
  }
};
