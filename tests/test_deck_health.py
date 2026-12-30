"""system/deck-health with stand-ins for OpenDeck, the processes and the clock."""
import contextlib, importlib.util, io, json, os, subprocess, sys, tempfile, unittest
from importlib.machinery import SourceFileLoader
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
FILE = str(Path(__file__).resolve().parent.parent / 'system/deck-health')
spec = importlib.util.spec_from_loader('deck_health', SourceFileLoader('deck_health', FILE))
health = importlib.util.module_from_spec(spec)
spec.loader.exec_module(health)


class Health(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='deck health ')
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.state = self.dir / 'deck-health.json'
        self.now, self.pid, self.running, self.reloaded = 1000.0, '42', set(), []
        for n in 'timer', 'weather':
            exe = self.exe(n)
            exe.parent.mkdir(parents=True), exe.write_text(''), exe.chmod(0o755)
        for target, new in {'opendeck_pid': lambda: self.pid, 'programs': lambda: self.running, 'reload': self.reloaded.append}.items():
            p = mock.patch.object(health, target, new)
            p.start(), self.addCleanup(p.stop)
        for p in (mock.patch.dict(os.environ, {'XDG_RUNTIME_DIR': str(self.dir), 'XDG_CONFIG_HOME': str(self.dir / 'my config')}),
                  mock.patch.object(health.time, 'monotonic', lambda: self.now), mock.patch.object(health.time, 'sleep', self.sleep)):
            p.start(), self.addCleanup(p.stop)
        self.while_waiting = lambda: None

    def sleep(self, s):
        self.now += s
        self.while_waiting()

    def exe(self, n):
        return self.dir / f'my config/opendeck/plugins/dev.deckplugins.{n}.sdPlugin/x86_64-unknown-linux-gnu/bin/opendeck-{n}'

    def check(self):
        self.reloaded.clear()
        with contextlib.redirect_stdout(io.StringIO()):
            health.check()
        return list(self.reloaded)

    def test_recovers_only_what_is_missing(self):
        self.running = {str(self.exe('weather'))}
        self.assertEqual(self.check(), [])  # OpenDeck has just started
        self.assertEqual(self.check(), ['dev.deckplugins.timer.sdPlugin'])
        self.running.add(str(self.exe('timer')))
        self.now += 10000
        self.assertEqual(self.check(), [])

    def test_not_if_it_comes_back_by_itself(self):
        self.running = {str(self.exe('weather'))}
        self.check()
        self.while_waiting = lambda: self.running.add(str(self.exe('timer')))
        self.assertEqual(self.check(), [])

    def test_not_if_opendeck_restarts_meanwhile(self):
        self.check()
        self.while_waiting = lambda: setattr(self, 'pid', '43')
        self.assertEqual(self.check(), [])

    def test_waits_longer_each_time(self):
        self.running = {str(self.exe('weather'))}
        self.check()
        times = []
        for _ in range(24 * 30):  # a day, every 2 minutes
            if self.check():
                times.append(self.now)
            self.now += 120
        self.assertLessEqual(len(times), 10)
        self.assertGreaterEqual(times[1] - times[0], 300)
        self.assertGreater(times[-1] - times[-2], 5 * 3600)

    def test_damaged_or_old_state(self):
        for text in '', '{', '[]', '{"main": "42"}', '{"main": "42", "timer": 5.0}', '{"main": "42", "paused": {"timer": 1}}':
            self.state.write_text(text)
            self.assertEqual(self.check(), [], text)
            self.assertEqual(json.loads(self.state.read_text()), {'main': '42', 'paused': {}})
        self.assertEqual(len(self.check()), 2)

    def test_quiet_without_opendeck_or_runtime_folder(self):
        self.pid = None
        self.assertEqual(self.check(), [])
        self.assertFalse(self.state.exists())
        self.pid = '42'
        with mock.patch.dict(os.environ):
            del os.environ['XDG_RUNTIME_DIR']
            self.assertEqual(self.check(), [])


class Processes(unittest.TestCase):
    def test_finds_a_program_with_spaces_in_its_path(self):
        with tempfile.TemporaryDirectory(prefix='a b ') as d:
            exe = Path(d) / 'my program'
            exe.symlink_to('/usr/bin/sleep')
            p = subprocess.Popen([str(exe), '20'])
            try:
                self.assertIn(str(exe), health.programs())
            finally:
                p.kill(), p.wait()
            self.assertNotIn(str(exe), health.programs())

    def test_opendeck_that_does_not_answer(self):
        with mock.patch.object(health.subprocess, 'run', side_effect=subprocess.TimeoutExpired('systemctl', 10)):
            self.assertIsNone(health.opendeck_pid())
        with mock.patch.object(health.subprocess, 'run', side_effect=FileNotFoundError):
            self.assertIsNone(health.opendeck_pid())

    def opendeck_pid(self, answer, code=0):
        with mock.patch.object(health.subprocess, 'run', return_value=subprocess.CompletedProcess([], code, answer, '')):
            return health.opendeck_pid()

    def test_opendeck_that_restarted_itself(self):
        with tempfile.TemporaryDirectory(prefix='a b ') as d:
            group = Path(d) / 'app.slice/opendeck'
            group.mkdir(parents=True)
            exe = Path(d) / 'opendeck'
            exe.symlink_to('/usr/bin/sleep')
            other, p = subprocess.Popen(['/usr/bin/sleep', '20']), subprocess.Popen([str(exe), '20'])
            try:
                with mock.patch.object(health, 'CGROUPS', Path(d)):
                    answer = 'MainPID=0\nControlGroup=/app.slice/opendeck\n'
                    self.assertIsNone(self.opendeck_pid(answer))  # no list of processes
                    (group / 'cgroup.procs').write_text(f'{other.pid}\n999999999\n')
                    self.assertIsNone(self.opendeck_pid(answer))  # only a plugin is left
                    (group / 'cgroup.procs').write_text(f'{other.pid}\n999999999\n{p.pid}\n')
                    self.assertEqual(self.opendeck_pid(answer), str(p.pid))
            finally:
                for x in other, p:
                    x.kill(), x.wait()

    def test_opendeck_that_systemd_knows_or_does_not(self):
        self.assertEqual(self.opendeck_pid('MainPID=42\nControlGroup=/x\n'), '42')
        self.assertIsNone(self.opendeck_pid('MainPID=0\nControlGroup=\n'))
        self.assertIsNone(self.opendeck_pid(''))
        self.assertIsNone(self.opendeck_pid('MainPID=42\n', 1))


if __name__ == '__main__':
    unittest.main()
