#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""An exact note jump must replace progress held after an ambiguous restore."""
import argparse
import shutil
import sqlite3
import sys
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'tools'))
from check_windows_host import fields, run_phase


def check(package, output):
    def run(phase, data, actions):
        script = output / (phase + '.script')
        script.write_text('\n'.join([*actions, 'quit']) + '\n', encoding='utf-8')
        code, _, _ = run_phase(package / 'EXReader.exe', script, output, phase, data,
                               package, 120, offscreen=True, font=package / 'Reader.otf')
        log = (output / phase / 'drive.log').read_text(encoding='utf-8')
        assert code == 0, log
        states = [line.split('\t') for line in log.splitlines() if line.startswith('STATE\t')]
        return {row[2]: fields(row[4]) for row in states}

    original = output / 'original'
    original.mkdir()
    run('A', original, [f'import|{package / "Sample.epub"}', 'open|EXReader benchmark',
                        'select_all', 'note|Chapter start', 'add_note', 'check|notes|1',
                        'next', 'check|page|2'])
    # A library from before the shell shelf cache restores from epub_progress.
    restored = output / 'restored'
    restored.mkdir()
    database = restored / 'library.sqlite'
    shutil.copyfile(original / 'library.sqlite', database)
    with closing(sqlite3.connect(database)) as db:
        saved, = db.execute('SELECT position FROM epub_progress').fetchone()
    states = run('B', restored, ['open|EXReader benchmark', 'state|fallback',
                                 'jump_note|0', 'check|selection|nonempty', 'state|jumped'])
    assert saved > 0 and int(states['fallback']['offset']) == saved
    assert '歧义' in states['fallback']['status']
    assert states['fallback']['progress_record_preserved'] == '1'
    assert states['jumped']['offset'] == states['jumped']['selection_start'] == '0'
    assert states['jumped']['progress_record_preserved'] == '0'
    with closing(sqlite3.connect(database)) as db:
        assert db.execute('SELECT position FROM epub_progress').fetchall() == [(0,)]


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--package', type=Path, required=True)
    args = parser.parse_args()
    with TemporaryDirectory() as temp:
        check(args.package.resolve(), Path(temp))
