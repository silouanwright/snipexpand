#!/usr/bin/env python3
"""Replay raw keycodes under real XKB layouts in the guarded guest's Firefox."""
import argparse
import datetime
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess as sp
import tempfile
import time

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('guest_campaign', HERE / 'guest-campaign.py')
guest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guest)

# Evdev keycodes, named by their US QWERTY position.
K = dict(q=16, w=17, e=18, r=19, t=20, y=21, o=24, a=30, s=31, d=32, f=33, z=44, x=45, c=46, b=48,
         n=49, m=50, one=2, two=3, semicolon=39, apostrophe=40, space=57, shift=42, ralt=100, lalt=56,
         caps=58, backspace=14, f8=66, f9=67)


def keys(*names):
    return ' '.join(str(K[n]) if n in K else n for n in names)


US_TRIGGER = keys('z', 'q', 'x', 'space')

# known: the follow-up issue that explains an expected failure. A known case that
# passes fails the campaign so its expectation is updated with the fix.
CASES = [
    dict(name='us-baseline', layout='us', keys=US_TRIGGER, expect='us-ok'),
    dict(name='de-qwertz-letters', layout='de', keys=keys('z', 'y', 'apostrophe', 'space'), expect='de-ok'),
    dict(name='de-altgr-at', layout='de', keys=keys('x', '+100', 'q', '-100', 'q', 'space'), expect='altgr-ok'),
    dict(name='fr-azerty-accent', layout='fr', keys=keys('q', 'w', 'two', 'space'), expect='fr-ok'),
    dict(name='ru-cyrillic', layout='ru', keys=keys('semicolon', 'e', 'r', 'space'), expect='ru-ok'),
    dict(name='us-dvorak', layout='us', variant='dvorak', keys=keys('a', 's', 'd', 'space'), expect='dvorak-ok'),
    dict(name='held-shift-uppercase', layout='us', keys=keys('+42', 'x', 'q', 'z', '-42', 'space'), expect='shift-ok'),
    dict(name='shift-space-terminator', layout='us', keys=keys('z', 'q', 'x', '+42', 'space', '-42'),
         expect='us-ok'),
    dict(name='ctrl-shortcut-cancels', layout='us', keys=keys('z', 'q', '+29', 'c', '-29', 'x', 'space'),
         expect='zqx '),
    dict(name='caps-lock-uppercase', layout='us', keys=keys('caps', 'x', 'q', 'z', 'space', 'caps'),
         expect='shift-ok'),
    dict(name='caps-lock-no-false-match', layout='us', keys=keys('caps', 'z', 'q', 'x', 'space', 'caps'),
         expect='ZQX '),
    dict(name='caps-as-backspace', layout='us', options='caps:backspace',
         keys=keys('z', 'q', 'a', 'caps', 'x', 'space'), expect='us-ok'),
    dict(name='second-group-letters', layout='us,ru', options='grp:alt_shift_toggle',
         keys=keys('+56', '+42', '-42', '-56', 'semicolon', 'e', 'r', 'space'), expect='ru-ok'),
    dict(name='second-group-no-false-match', layout='us,ru', options='grp:alt_shift_toggle',
         keys=keys('+56', '+42', '-42', '-56', 'z', 'q', 'x', 'space'), expect='яйч '),
    dict(name='us-intl-dead-acute', layout='us', variant='intl',
         keys=keys('c', 'a', 'f', 'apostrophe', 'e', 'space'), expect='dead-ok'),
    dict(name='compose-key-acute', layout='us', options='compose:ralt',
         keys=keys('c', 'a', 'f', 'ralt', 'apostrophe', 'e', 'space'), expect='dead-ok'),
    dict(name='held-key-repeat-no-false-match', layout='us',
         keys=keys('a', 'h48:1200', 'c', 'space'), expect_re='^ab{3,}c $'),
    dict(name='held-trigger-letter-no-false-match', layout='us',
         keys=keys('z', 'q', 'h45:1200', 'space'), expect_re='^zqx{3,} $'),
    dict(name='held-key-then-trigger', layout='us',
         keys=keys('h30:1200', 'space', 'z', 'q', 'x', 'space'), expect_re='^a{3,} us-ok$'),
    dict(name='fast-typing-5ms', layout='us', keys='t5 ' + ' '.join([US_TRIGGER] * 10), expect='us-ok' * 10),
    dict(name='shift-on-second-keyboard', layout='us',
         keys=keys('d1', '+42', 'd0', 'x', 'q', 'z', 'd1', '-42', 'd0', 'space'), expect='shift-ok'),
    dict(name='unplug-with-shift-held', layout='us',
         keys=keys('d1', '+42', 'x1', 'w700', 'd0') + ' ' + US_TRIGGER, expect='us-ok'),
    dict(name='layout-change-while-running', layout='us', runtime_layout='de', restart=False,
         keys=keys('z', 'y', 'apostrophe', 'space'), expect='de-ok'),
    # After an expansion the seat carries our virtual keyboard's startup keymap
    # until a physical key is used again.
    dict(name='layout-change-then-two-expansions', layout='us', runtime_layout='de',
         keys=keys('z', 'y', 'apostrophe', 'space', 'z', 'y', 'apostrophe', 'space'), expect='de-okde-ok'),
    # Issue #1 (newline_mode: shift_enter vs enter) and Issue #3 (uinput emoji compose).
    dict(name='shift-enter-wayland', layout='us', keys=keys('s', 'f', 't', 'space'),
         expect='Line 1\nLine 2', expect_enter_shift=True),
    dict(name='enter-default-no-shift', layout='us', keys=keys('e', 'n', 't', 'space'),
         expect='Line 1\nLine 2', expect_enter_shift=False),
    dict(name='shift-enter-uinput', layout='us', config_overrides={'injection_backend': 'uinput'},
         keys=keys('s', 'f', 't', 'space'), expect='Line 1\nLine 2', expect_enter_shift=True),
    dict(name='uinput-emoji-compose', layout='us',
         config_overrides={'injection_backend': 'uinput', 'non_bmp_input': 'compose'},
         mask_wtype=True,
         keys=keys('e', 'm', 'o', 'space'), expect='ok 😁'),
    # Opt-in: on the desktop-20261023-v1 image, s2idle never woke and the guest stopped responding.
    dict(name='suspend-resume', layout='us', suspend=True, optional=True,
         keys='w9000 ' + US_TRIGGER, expect='us-ok'),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--repo', type=Path, default=Path.home() / 'snipexpand')
    parser.add_argument('--event-delay', type=int, default=90)
    parser.add_argument('--pause', type=int, default=500)
    parser.add_argument('--only', action='append',
                        help='Run only the named case (repeatable); required for optional cases')
    args = parser.parse_args()
    if not args.only and os.environ.get('SNIPEXPAND_VM_INPUT_ONLY'):
        args.only = os.environ['SNIPEXPAND_VM_INPUT_ONLY'].split(',')
    guest.require_guest()  # Must precede all desktop, service, clipboard, and input operations.
    guest.session_environment()
    repo = args.repo.resolve()
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%dT%H%M%S%fZ')
    out = Path.home() / 'test-results' / f'{stamp}-input'
    out.mkdir(parents=True)
    cases = [c for c in CASES if (c['name'] in args.only if args.only else not c.get('optional'))]
    result = {'application': 'input', 'passed': False, 'event_delay_ms': args.event_delay,
              'expansion_pause_ms': args.pause, 'cases': []}

    def state(which):
        if which == 'activewindow':
            lock = json.loads(sp.check_output(['omarchy-shell', 'lock', 'status'], timeout=5))
            if any(lock.get(key) for key in ('locked', 'requested', 'pending', 'sessionLocked', 'secure')):
                raise RuntimeError('Guest session is locked; input refused')
        return json.loads(sp.check_output(['hyprctl', which, '-j']))

    def option(name):
        reply = json.loads(sp.check_output(['hyprctl', 'getoption', 'input:' + name, '-j']))
        return reply.get('str', '')

    def set_layout(layout, variant='', options=''):
        code = 'hl.config({ input = { kb_layout = %s, kb_variant = %s, kb_options = %s } })' % (
            json.dumps(layout), json.dumps(variant), json.dumps(options))
        reply = sp.run(['hyprctl', 'eval', code], capture_output=True, text=True, timeout=5)
        applied = (option('kb_layout'), option('kb_variant'), option('kb_options'))
        if applied != (layout, variant, options):
            raise RuntimeError(f'Layout not applied: wanted {(layout, variant, options)}, got {applied}; '
                               f'hyprctl said {reply.stdout.strip()} {reply.stderr.strip()}')
        time.sleep(.5)

    config = out / 'config'
    shutil.copytree(repo / 'tests/compatibility/input', config)
    config_file = config / 'snipexpand/config.yml'
    base_config_text = config_file.read_text()

    def write_case_config(overrides):
        lines = base_config_text.splitlines()
        remaining = dict(overrides or {})
        updated = []
        for line in lines:
            key, sep, _ = line.partition(':')
            stripped = key.strip()
            if sep and stripped in remaining:
                updated.append(f'{stripped}: {remaining.pop(stripped)}')
            else:
                updated.append(line)
        for key, value in remaining.items():
            updated.append(f'{key}: {value}')
        config_file.write_text('\n'.join(updated) + '\n')

    cache = Path(tempfile.mkdtemp(prefix='sx-input-'))
    env = os.environ.copy()
    env.update(XDG_CONFIG_HOME=str(config), RUST_LOG='snipexpand::daemon=debug,snipexpand::keyboard=debug',
               SNIPEXPAND_E2E_EVENT_DELAY_MS=str(args.event_delay))
    daemon = app = None
    original = None
    dlog = (out / 'daemon.log').open('ab')
    alog = (out / 'application.log').open('ab')

    def stop(process):
        if process is None:
            return
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            return
        try:
            process.wait(timeout=5)
        except sp.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=5)

    base_path = env.get('PATH', '')
    masked_bin = out / 'masked-wtype-bin'
    masked_bin.mkdir()
    wtype_shim = masked_bin / 'wtype'
    wtype_shim.write_text(
        '#!/bin/sh\n'
        'echo "Compositor does not support the virtual keyboard protocol" >&2\n'
        'exit 1\n'
    )
    wtype_shim.chmod(0o755)

    def start_daemon(mask_wtype=False):
        dlog.write(f'\n=== daemon start {time.time()} mask_wtype={mask_wtype} ===\n'.encode())
        dlog.flush()
        run_env = env.copy()
        run_env['PATH'] = f'{masked_bin}:{base_path}' if mask_wtype else base_path
        process = sp.Popen([str(repo / 'target/release/snipexpand')], env=run_env, stdout=dlog,
                           stderr=sp.STDOUT, start_new_session=True)
        time.sleep(1.5)
        if process.poll() is not None:
            raise RuntimeError('Guest daemon exited during startup')
        return process

    def drive(*driver_args, during=None, timeout=60):
        alog.write(f'\n=== driver {driver_args} ===\n'.encode())
        alog.flush()
        driver = sp.Popen([str(repo / 'target/debug/examples/e2e_type'), *driver_args], env=env,
                          stdout=alog, stderr=sp.STDOUT, start_new_session=True)
        deadline = time.monotonic() + timeout
        try:
            if during:
                during()
            while driver.poll() is None:
                if time.monotonic() > deadline:
                    raise RuntimeError('Input driver timed out')
                if state('activewindow').get('address') != target['address']:
                    raise RuntimeError('Guest focus changed during input; result discarded')
                time.sleep(.05)
            if driver.returncode:
                raise RuntimeError(f'Input driver failed ({driver.returncode})')
        finally:
            stop(driver)

    def suspend():
        time.sleep(2)
        reply = sp.run(['sudo', '-S', '-p', '', 'rtcwake', '-m', 'freeze', '-s', '4'],
                       input=b'snipexpand-test\n', capture_output=True, timeout=60)
        (out / 'suspend.log').write_bytes(reply.stdout + reply.stderr)
        if reply.returncode:
            raise RuntimeError('rtcwake freeze failed; see suspend.log')

    try:
        if sp.run(['pgrep', '-x', 'snipexpand'], stdout=sp.DEVNULL).returncode == 0:
            raise RuntimeError('A SnipExpand daemon is already running in the guest')
        original = (option('kb_layout'), option('kb_variant'), option('kb_options'))
        fcitx = sp.run(['fcitx5-remote', '-n'], capture_output=True, text=True, timeout=5)
        result['environment'] = {
            'original_layout': original,
            'fcitx5_running': sp.run(['pgrep', '-x', 'fcitx5'], stdout=sp.DEVNULL).returncode == 0,
            'fcitx5_input_method': fcitx.stdout.strip() or fcitx.stderr.strip(),
            **{key: os.environ.get(key) for key in ('GTK_IM_MODULE', 'QT_IM_MODULE', 'XMODIFIERS')},
            'keyboards': [{k: kb.get(k) for k in ('name', 'layout', 'variant', 'options', 'active_keymap')}
                          for kb in state('devices').get('keyboards', [])],
        }
        known = {w['address'] for w in state('clients')}
        app_env = os.environ.copy()
        app_env['SNIPEXPAND_COMPATIBILITY_ROOT'] = str(cache)
        app = sp.Popen([str(repo / 'tests/compatibility/launch-target.sh'), 'firefox'], env=app_env,
                       stdout=alog, stderr=sp.STDOUT, start_new_session=True)
        target = None
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline and target is None:
            targets = [w for w in state('clients') if w['address'] not in known and
                       'SnipExpand compatibility target' in w['title']]
            target = targets[0] if targets else None
            time.sleep(.2)
        if target is None:
            raise RuntimeError('No target window appeared')
        sp.run(['hyprctl', 'dispatch', 'hl.dsp.focus({ window = ' + json.dumps('address:' + target['address']) + ' })'],
               check=True, stdout=sp.DEVNULL)
        time.sleep(1)
        for case in cases:
            record = {'name': case['name'], 'known': case.get('known')}
            try:
                if state('activewindow').get('address') != target['address']:
                    raise RuntimeError('Guest focus changed before input')
                stop(daemon)
                write_case_config(case.get('config_overrides'))
                set_layout(case['layout'], case.get('variant', ''), case.get('options', ''))
                log_start = (out / 'daemon.log').stat().st_size
                daemon = start_daemon(mask_wtype=bool(case.get('mask_wtype')))
                if case.get('runtime_layout'):
                    set_layout(case['runtime_layout'])
                    time.sleep(1)
                if 'expect_enter_shift' in case:
                    drive('--keys', str(K['f9']))
                drive('--keys', case['keys'], during=suspend if case.get('suspend') else None)
                time.sleep(args.pause / 1000)
                if daemon.poll() is not None:
                    raise RuntimeError('Daemon exited during the case')
                stop(daemon)
                daemon = None
                with (out / 'daemon.log').open('rb') as log:
                    log.seek(log_start)
                    segment = log.read().decode(errors='replace')
                record['decoded'] = ''.join(re.findall(r"\) -> '(.)'", segment))
                record['daemon_matches'] = segment.count('Trigger matched')
                set_layout('us')
                sp.run(['wl-copy', '--clear'], check=True, timeout=5)
                drive('--copy-clear')
                actual = sp.check_output(['wl-paste', '--no-newline'], timeout=5).decode(errors='replace')
                if 'expect' in case:
                    passed = actual == case['expect']
                    record['expected'] = case['expect']
                else:
                    passed = re.fullmatch(case['expect_re'], actual) is not None
                    record['expected_pattern'] = case['expect_re']
                if 'expect_enter_shift' in case:
                    sp.run(['wl-copy', '--clear'], check=True, timeout=5)
                    drive('--keys', '66 +29 46 -29')
                    raw_events = sp.check_output(['wl-paste', '--no-newline'], timeout=5).decode(errors='replace')
                    events = json.loads(raw_events)
                    enter_downs = [e for e in events if e.get('type') == 'keydown' and e.get('key') == 'Enter']
                    shift_flags = [bool(e.get('shiftKey')) for e in enter_downs]
                    record['enter_shift_keys'] = shift_flags
                    record['expected_enter_shift'] = case['expect_enter_shift']
                    passed = passed and len(shift_flags) >= 1 and all(
                        flag == case['expect_enter_shift'] for flag in shift_flags
                    )
                record.update(actual=actual, passed=passed)
            except Exception as error:
                record.update(passed=False, error=str(error))
                sp.run(['grim', str(out / (case['name'] + '-failure.png'))], stdout=sp.DEVNULL, stderr=sp.DEVNULL)
            if record['passed']:
                record['status'] = 'unexpected-pass' if case.get('known') else 'pass'
            else:
                record['status'] = 'known-failure' if case.get('known') and 'error' not in record else 'fail'
            result['cases'].append(record)
            print(json.dumps(record, ensure_ascii=False), flush=True)
        # Verify doctor --json inside a real live Wayland session (Issue #4).
        write_case_config(None)
        doc_proc = sp.run(
            [str(repo / 'target/release/snipexpand'), 'doctor', '--json'],
            env=env, capture_output=True, text=True, timeout=15,
        )
        try:
            doc_report = json.loads(doc_proc.stdout)
            result['doctor'] = doc_report
            by_id = {c['id']: c for c in doc_report.get('checks', [])}
            vk_ok = by_id.get('wayland_virtual_keyboard', {}).get('ok') is True
            uinput_opt = by_id.get('uinput_writable', {}).get('optional') is True
            doc_passed = vk_ok and uinput_opt
            doc_record = {
                'name': 'doctor-wayland-guest',
                'passed': doc_passed,
                'status': 'pass' if doc_passed else 'fail',
                'wayland_virtual_keyboard': by_id.get('wayland_virtual_keyboard'),
                'uinput_writable': by_id.get('uinput_writable'),
                'wtype': by_id.get('wtype'),
            }
        except Exception as error:
            doc_record = {'name': 'doctor-wayland-guest', 'passed': False, 'status': 'fail',
                          'error': f'{error}; stdout={doc_proc.stdout!r}; stderr={doc_proc.stderr!r}'}
        result['cases'].append(doc_record)
        print(json.dumps(doc_record, ensure_ascii=False), flush=True)
        result['passed'] = all(c['status'] in ('pass', 'known-failure') for c in result['cases'])
    except Exception as error:
        result.update(passed=False, error=str(error))
        sp.run(['grim', str(out / 'failure.png')], stdout=sp.DEVNULL, stderr=sp.DEVNULL)
    finally:
        for process in (daemon, app):
            stop(process)
        if original:
            try:
                set_layout(*original)
            except Exception as error:
                result['restore_error'] = str(error)
        dlog.close()
        alog.close()
        (out / 'result.json').write_text(json.dumps(result, indent=2, ensure_ascii=False) + '\n')
        print(json.dumps({'artifacts': str(out), **result}, ensure_ascii=False), flush=True)
    return 0 if result['passed'] else 1


if __name__ == '__main__':
    raise SystemExit(main())
