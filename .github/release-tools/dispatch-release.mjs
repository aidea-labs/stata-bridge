import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

export function alreadyRunning(runs, tag) {
  return runs.some(run => run.headBranch === tag && run.event === 'workflow_dispatch' && run.status !== 'completed');
}
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [workflow, tag, ...inputs] = process.argv.slice(2);
  if (!['cargo-dist-release.yml','desktop-release.yml'].includes(workflow)) throw new Error('Unexpected workflow');
  const repo = process.env.GITHUB_REPOSITORY;
  const runs = JSON.parse(execFileSync('gh',['run','list','--repo',repo,'--workflow',workflow,
    '--branch',tag,'--limit','30','--json','headBranch,event,status'],{encoding:'utf8'}));
  if (alreadyRunning(runs, tag)) {
    console.log(`Already running ${workflow} for ${tag}; waiting instead of redispatching`);
  } else {
    execFileSync('gh',['workflow','run',workflow,'--repo',repo,'--ref',tag,...inputs.flatMap(input=>['-f',input])],{stdio:'inherit'});
  }
}
