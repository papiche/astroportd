"""Tous les tests de fumée navigateur, quelques-uns à la fois ; un test en échec est rejoué seul avant d'être dit en échec (une
machine chargée ralentit la page, pas la règle vérifiée). Code de sortie 1 s'il en reste.

    ~/.astro/bin/python tests/browser/run_all.py [--jobs 4] [nom…]     # ex. invite pay
"""
import argparse, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).parent
ap = argparse.ArgumentParser()
ap.add_argument('--jobs', type=int, default=4)
ap.add_argument('names', nargs='*')
args = ap.parse_args()
tests = [HERE / f'smoke_{n}.py' for n in args.names] or sorted(HERE.glob('smoke_*.py'))

def run(test):
    t0 = time.time()
    with tempfile.TemporaryDirectory() as out:
        try:
            r = subprocess.run([sys.executable, str(test), out], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=400)
            code, log = r.returncode, r.stdout
        except subprocess.TimeoutExpired as e:
            code, log = 124, (e.stdout or b'').decode(errors='replace') + '\ndélai dépassé'
    print(f'{"OK  " if code == 0 else "KO  "} {test.stem} ({time.time() - t0:.0f} s)', flush=True)
    return test, code, log

with ThreadPoolExecutor(args.jobs) as pool:
    failed = [t for t, code, _ in pool.map(run, tests) if code]
left = []
for test in failed:
    print(f'… {test.stem} rejoué seul', flush=True)
    _, code, log = run(test)
    if code:
        left.append(test.stem)
        print('\n'.join([x for x in log.splitlines() if x.startswith('FAIL')] or log.splitlines()[-25:]), flush=True)
print(f'{len(tests) - len(left)} réussis, {len(left)} en échec {" ".join(left)}')
sys.exit(1 if left else 0)
