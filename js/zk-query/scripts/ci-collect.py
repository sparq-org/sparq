"""Fetch only this run's optional compiler entries outside the offline bridge.

A late or absent file never grants a pass. The normal test generates its own
program, validates every key it uses, and executes all remaining comparisons.
"""

import json
import os
from pathlib import Path
import subprocess
import time


def collect(root, run_id, attempt, sha, warm=False):
    incoming = root / 'query-incoming'
    incoming.mkdir(exist_ok=True)
    pending = {f'query-programs-{sha}-{attempt}-{i}': str(i) for i in range(2)}
    if warm:
        pending.clear()
    pending[f'query-live-{sha}-{attempt}'] = 'live'
    deadline = time.monotonic() + 85 * 60
    while pending and time.monotonic() < deadline:
        time.sleep(30 if warm else 90)
        if (root / 'query-package-evidence/compiler-agreement.json').exists():
            return
        try:
            names = subprocess.check_output([
                'gh', 'api', f'repos/{{owner}}/{{repo}}/actions/runs/{run_id}/artifacts',
                '--jq', '[.artifacts[].name]',
            ], timeout=30, text=True)
            for name in sorted(pending.keys() & set(json.loads(names))):
                stripe = pending[name]
                if stripe == 'live':
                    jobs = json.loads(subprocess.check_output([
                        'gh', 'api', f'repos/{{owner}}/{{repo}}/actions/runs/{run_id}/attempts/{attempt}/jobs',
                        '--jq', '[.jobs[] | select(.name == "Prepare query compiler entries (0)") | [.head_sha,.conclusion]]',
                    ], timeout=30, text=True))
                    if jobs != [[sha, 'success']]:
                        continue
                stage = incoming / f'stage-{stripe}'
                subprocess.run(['gh', 'run', 'download', run_id, '--name', name,
                                '--dir', str(stage)], check=True, timeout=60)
                stage.rename(incoming / stripe)
                del pending[name]
                print('Received', name, flush=True)
        except (subprocess.SubprocessError, OSError, ValueError) as error:
            print('Cache transfer unavailable. Remaining programs run locally.', error, flush=True)
            return


if __name__ == '__main__':
    collect(Path(os.environ['RUNNER_TEMP']), os.environ['GITHUB_RUN_ID'],
            os.environ['GITHUB_RUN_ATTEMPT'], os.environ['GITHUB_SHA'], os.getenv('QUERY_WARM') == 'true')
