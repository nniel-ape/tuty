"""Measure delivery to a mouse-reporting PTY through the native input handlers."""
from pathlib import Path
import argparse
import os
import statistics
import tempfile
import time

import smoke

PROGRAM = r"""
import os, select, time, tty
tty.setraw(0)
os.write(1,b'\033[?1000h\033[?1006hREADY')
i = 0
keys = 0
while True:
    if select.select([0],[],[],0.06)[0]:
        data = os.read(0,4096)
        stamp = time.time_ns()
        with open('received','ab') as f:
            f.write(data)
        if b'x' in data:
            keys += 1
            with open('times','a') as f:
                print(stamp,file=f)
    i += 1
    os.write(1, ('\033]2;STEP%d\007\r%06d\033[%dG'%(i,i,keys+1)).encode())
"""


def run(root, count, width, height):
    path = root / 'control.sock'
    log = root / 'paint.log'
    with log.open('wb') as output:
        app = smoke.AppProcess(path, env=dict(os.environ, TUTY_TEST_PAINT_TIMES='1'), stderr=output)
    try:
        wire = smoke.Wire(path)
        sid = wire.request('create', dict(cwd=str(root), program='/usr/bin/python3',
            args=['-c', PROGRAM], size=dict(columns=160, rows=45,
                                          cell_width=8, cell_height=16)))['value']['id']
        wire.close()
        ui = smoke.Window(root, sid)
        ui.command(f'resize {width} {height}')
        smoke.until(lambda: (ui.status() or '').startswith('STEP'))
        ui.command('frame 3')
        received = root / 'received'
        times = root / 'times'
        for _ in range(count):
            ui.command('scroll 400 300 0 -20 line')
        delays = []
        starts = []
        for i in range(41):
            start = time.time_ns()
            starts.append(start)
            ui.command('type x')
            stamp = smoke.until(lambda: times.exists() and
                len(lines := times.read_text().splitlines()) > i and lines[i])
            delays.append((int(stamp)-start)/1e6)
            ui.command('frame 1')
            time.sleep(0.035)
        data = received.read_bytes()
        ui.disconnect()
        print(count, 'scrolls, ms after burst / median / p95', round(delays[0],2),
              round(statistics.median(delays[1:]),2), round(sorted(delays[1:])[37],2))
        frames = {}
        for line in log.read_text().splitlines():
            if line.startswith('tuty-paint '):
                _, columns, rows, key, ns = line.split()
                if 1 <= int(key) <= len(starts) and int(ns) >= starts[int(key)-1]:
                    frames.setdefault(int(key), int(ns))
        painted = [(stamp-starts[key-1])/1e6 for key, stamp in frames.items()]
        assert len(painted) >= 38, len(painted)
        print('grid', columns, rows, 'matched paints', len(painted),
              'driver to paint p95 ms', round(sorted(painted)[int(len(painted)*.95)],2))
        assert data.count(b'\x1b[<65;') == count*20 and data.endswith(b'x'*41), len(data)
    finally:
        app.terminate()


def background_title(root):
    path = root / 'control.sock'
    app = smoke.AppProcess(path)
    try:
        wire = smoke.Wire(path)

        def layout(action, **args):
            return wire.request('layout', dict(action=action, **args))['value']

        workspace = layout('create_workspace', root=str(root))['tree']['active']

        def launch(code):
            wire.request('launch', dict(workspace=workspace, placement={'placement': 'tab'},
                                        program='/usr/bin/python3', args=['-c', code]))

        launch(PROGRAM)
        tab = wire.request('tree', {'revision': None})['value']['tree']['workspaces'][0]['active_tab']
        layout('use_terminal_title', tab=tab)
        ui = smoke.Window(root, None)

        def row():
            return ui.command('find id:tab-' + tab)['elements'][0]

        smoke.until(lambda: row()['label'].startswith('STEP'))
        launch('import time; time.sleep(60)')
        smoke.until(lambda: not row().get('selected'))
        for _ in range(3):
            title = row()['label']
            smoke.until(lambda: row()['label'] != title and row()['label'].startswith('STEP'), timeout=2)
            assert not row().get('selected')
        print('Background title continued updating')
        ui.disconnect()
        wire.close()
    finally:
        app.terminate()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--optimized', action='store_true')
    if parser.parse_args().optimized:
        smoke.BIN = smoke.BIN.parent / 'release'
    for count, width, height in [(12, 689, 540), (12, 1368, 940), (20, 1368, 940), (20, 2044, 1400)]:
        with tempfile.TemporaryDirectory(prefix='tuty-input-',dir='/tmp') as tmp:
            run(Path(tmp), count, width, height)
    with tempfile.TemporaryDirectory(prefix='tuty-titles-',dir='/tmp') as tmp:
        background_title(Path(tmp))
