"""SnipExpand's checks; Oligarchy supplies VM lifecycle and real guest input."""
import json
import os
import shlex
import time

BUILD = [['cargo', 'build', '--locked', '--release', '--bin', 'snipexpand'],
         ['cargo', 'build', '--locked', '--example', 'e2e_type']]
PAYLOAD = ['target/release/snipexpand', 'target/debug/examples/e2e_type',
           'tests/compatibility', 'contrib/71-snipexpand-keyboard.rules', 'contrib/71-snipexpand-uinput.rules', 'tests/vm/guest-campaign.py', 'tests/vm/guest-input.py', 'tests/vm/guest-packages.py']


def application_result(output):
    # SSH stderr can follow the final JSON line (for example pacman warnings).
    for line in reversed(output.splitlines()):
        try:
            result = json.loads(line)
        except ValueError:
            continue
        if isinstance(result, dict) and 'application' in result and 'passed' in result:
            return result
    raise ValueError('No application result JSON in guest output')


def timing():
    profile = os.environ.get('SNIPEXPAND_VM_TIMING', 'standard')
    if profile not in ('standard', 'stress'):
        raise ValueError('Unknown SNIPEXPAND_VM_TIMING: ' + profile)
    return (90, 500) if profile == 'standard' else (15, 250)


def campaign_repeats():
    count = int(os.environ.get('SNIPEXPAND_VM_CAMPAIGN_REPEATS', '1'))
    if not 1 <= count <= 10:
        raise ValueError('SNIPEXPAND_VM_CAMPAIGN_REPEATS must be between 1 and 10')
    return count


def campaign(h, fixture='compatibility'):
    repeats = campaign_repeats()
    h.logged('packages', 'python3 ~/snipexpand/tests/vm/guest-packages.py', timeout=780)
    h.logged('install', 'python3 ~/guest-setup.py')
    event_delay, pause = (15, 250) if fixture == 'undo' else timing()
    results = []
    for index in range(repeats * 2):
        app = ('firefox', 'zed')[index % 2]
        label = app if index < 2 else f'{app}-{index // 2 + 1}'
        try:
            output = h.logged(label, f'python3 ~/snipexpand/tests/vm/guest-campaign.py {app} --event-delay {event_delay} --pause {pause} --fixture {fixture}', timeout=300)
            result = application_result(output.decode())
        except Exception as error:
            try:
                result = application_result((h.out / (label + '.log')).read_text())
            except (OSError, ValueError, IndexError):
                result = {'passed': False, 'error': str(error)}
        (h.out / f'{label}-result.json').write_text(json.dumps(result, indent=2) + '\n')
        # Finish independent application coverage even when another application fails.
        results.append((label, result))
    for app, result in results:
        h.checks.append({'name': app, **result})
    (h.out / 'checks.json').write_text(json.dumps(h.checks, indent=2) + '\n')
    if not all(result['passed'] for _, result in results):
        raise RuntimeError('Firefox/Zed campaign has failed or unavailable cases; see per-app evidence')


def input_campaign(h):
    """Layouts, modifiers, dead keys, repeat, hotplug, and resume; not a release check."""
    h.logged('packages', 'python3 ~/snipexpand/tests/vm/guest-packages.py', timeout=780)
    h.logged('install', 'python3 ~/guest-setup.py')
    try:
        # SSH does not forward the environment; pass a case selection explicitly.
        only = ''.join(' --only ' + shlex.quote(name) for name in
                       os.environ.get('SNIPEXPAND_VM_INPUT_ONLY', '').split(',') if name)
        output = h.logged('input', 'python3 ~/snipexpand/tests/vm/guest-input.py' + only, timeout=900)
        result = application_result(output.decode())
    except Exception as error:
        try:
            result = application_result((h.out / 'input.log').read_text())
        except (OSError, ValueError, IndexError):
            result = {'passed': False, 'error': str(error)}
    (h.out / 'input-result.json').write_text(json.dumps(result, indent=2, ensure_ascii=False) + '\n')
    h.checks.append({'name': 'input', **result})
    (h.out / 'checks.json').write_text(json.dumps(h.checks, indent=2, ensure_ascii=False) + '\n')
    if not result['passed']:
        raise RuntimeError('Keyboard input campaign has failed or unexpectedly passing cases; see input-result.json')


def run(h):
    selection = os.environ.get('SNIPEXPAND_VM_CAMPAIGN', 'full')
    if selection not in ('full', 'core', 'firefox-zed', 'undo-stress', 'input'):
        raise ValueError('Unknown SNIPEXPAND_VM_CAMPAIGN: ' + selection)
    if selection == 'input':
        return input_campaign(h)
    if selection == 'undo-stress':
        return campaign(h, fixture='undo')
    if selection == 'firefox-zed':
        return campaign(h)
    h.logged('packages', 'python3 ~/snipexpand/tests/vm/guest-packages.py', timeout=60)
    failures = []
    if selection == 'full':
        try:
            campaign(h)
        except Exception as error:
            h.checks.append({'name': 'firefox-zed-suite', 'passed': False, 'error': str(error)})
            failures.append(str(error))
    # Native QMP setup intentionally keeps its daemon alive until guest teardown.
    # Run it last; Firefox/Zed clean up their own subprocesses before returning.
    try:
        core(h)
    except Exception as error:
        h.checks.append({'name': 'core-suite', 'passed': False, 'error': str(error)})
        failures.append(str(error))
    (h.out / 'checks.json').write_text(json.dumps(h.checks, indent=2) + '\n')
    if failures:
        raise RuntimeError('; '.join(failures))


def core(h):
    event_delay, pause = timing()
    h.logged('install', 'python3 ~/guest-setup.py')
    for app in ('nvim', 'chromium'):
        output=h.logged(app, f'python3 ~/guest-test.py {app} --event-delay {event_delay} --pause {pause}', timeout=240)
        result=application_result(output.decode())
        h.record(app, result['passed'], bytes=result.get('bytes'), guest_artifacts=result['artifacts'],
                 event_delay_ms=result['event_delay_ms'], expansion_pause_ms=result['expansion_pause_ms'])
    h.logged('native-setup', 'python3 ~/native-setup.py')
    h.client('intent','start','--test-result-id',h.agent,'--message','Native ASCII, Unicode, and multiline expansion')
    target=json.loads(h.remote('python3','/home/omarchy/guest-desktop.py','hyprctl','activewindow','-j'))
    if target.get('class') != 'chromium' or 'SnipExpand compatibility target' not in target.get('title',''):
        raise RuntimeError('Guest Chromium fixture is not focused')
    h.screenshot('native-before')
    # The fixture HTML auto-focuses its textarea; no host coordinates or input.
    for keys in (';ascii ', '<ENTER>;unicode ', '<ENTER>;multi '):
        h.client('send-keys','--keys',keys)
        time.sleep(.3)
    h.screenshot('native-expanded')
    h.client('send-keys','--keys','<C-a><C-c>')
    actual=h.ssh('python3 ~/guest-desktop.py wl-paste --no-newline')
    expected='ASCII 123 !?\n¯\\_(ツ)_/¯ 🧐 café 東京\nfirst line\nsecond line'.encode()
    (h.out/'native-actual.txt').write_bytes(actual)
    (h.out/'native-expected.txt').write_bytes(expected)
    h.record('native-qmp-expansion',actual==expected,bytes=len(actual))
    h.client('intent','end')
