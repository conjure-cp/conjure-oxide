const assert = require('node:assert/strict');
const test = require('node:test');
const update = require('./update-pr-comment.cjs');

process.env.BOT = 'conjure-bot[bot]';
process.env.PR_NUMBER = '42';
const note = 'Automatically assigned this pull request to @alice.\n\n' +
  'If it makes more sense for someone else to own it, feel free to reassign it.';

function thread() {
  const comments = new Map();
  const add = (body, login = process.env.BOT) => {
    const id = comments.size + 1;
    comments.set(id, {id, body, user: {login}});
  };
  const issues = {
    createComment: ({body}) => add(body),
    updateComment: ({comment_id, body}) => { comments.get(comment_id).body = body; },
    deleteComment: ({comment_id}) => comments.delete(comment_id),
  };
  const github = {rest: {issues}, paginate: async () => [...comments.values()]};
  const context = {repo: {owner: 'example', repo: 'project'}};
  return {comments, add, issues, post: part => update({github, context, ...part})};
}

test('assignment and reports can arrive in either order and be refreshed', async () => {
  const parts = [{author: 'alice'}, {reports: '## Book Preview'}];
  for (const order of [parts, [...parts].reverse()]) {
    const {comments, post} = thread();
    for (const part of order) await post(part);
    assert.ok(comments.get(1).body.includes('## Book Preview'));
    await post({reports: '## Code Coverage'});
    await post({author: 'alice'});
    assert.equal(comments.size, 1);
    assert.equal(comments.get(1).body,
      '<!-- pr-reports -->\n\n## Code Coverage\n\n<!-- pr-assignment -->\n\n' + note);
  }
});

test('migrate only known bot comments after a successful update', async () => {
  const {comments, add, issues, post} = thread();
  add(note, 'alice');
  add('<!-- coverage-report -->', 'bob');
  add(note + '\nExtra text');
  add(note);
  for (const marker of ['coverage-code-report', 'coverage-docs-report', 'coverage-report', 'docs-book-report']) {
    add('<!-- ' + marker + ' -->\nOld report');
  }
  const updateComment = issues.updateComment;
  issues.updateComment = async () => { throw new Error('update failed'); };
  await assert.rejects(post({reports: 'New report'}), /update failed/);
  assert.equal(comments.size, 8);
  issues.updateComment = updateComment;
  await post({reports: 'New report'});
  assert.deepEqual([...comments.keys()], [1, 2, 3, 8]);
  assert.ok(comments.get(8).body.endsWith('New report\n\n<!-- pr-assignment -->\n\n' + note));
});
