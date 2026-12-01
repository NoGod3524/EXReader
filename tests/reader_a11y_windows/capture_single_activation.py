# SPDX-License-Identifier: MIT
"""Collect shell keyboard evidence with at most one foreground activation."""
import time

import capture_shell
import w32


def main():
    activations = 0

    def bring_to_front_once(hwnd):
        nonlocal activations
        if activations == 0:
            activations += 1
            print('activating window for focus checks', flush=True)
            w32.user32.SetForegroundWindow(hwnd)
            time.sleep(.3)
        return w32.foreground() == hwnd

    previous = w32.bring_to_front
    w32.bring_to_front = bring_to_front_once
    try:
        return capture_shell.main()
    finally:
        w32.bring_to_front = previous
        print('set_foreground_calls=%d' % activations)


if __name__ == '__main__':
    raise SystemExit(main())
