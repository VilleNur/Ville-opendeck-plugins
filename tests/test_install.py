"""install.sh in temporary folders, with stand-ins for cargo, systemctl and opendeck.
Nothing here reaches the installed plugins: HOME and PATH are the test's own."""
import os, shutil, subprocess, tempfile, unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
NAMES = ('activevolume', 'weather', 'bosstimer', 'timer', 'sysmon', 'dashboard')
CARGO = '''[ "$FAIL" = build ] && exit 101
mkdir -p target/release
for n in activevolume weather bosstimer timer sysmon dashboard; do
  [ "$FAIL" = binary ] && [ $n = sysmon ] || echo "$VERSION" > target/release/opendeck-$n
done'''
# Moving the new timer into place fails, after three plugins have been replaced.
MV = '''case "$FAIL $*" in replace*new/dev.deckplugins.timer*) exit 1;; esac
exec /usr/bin/mv "$@"'''


class Install(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='deck install ')  # with spaces, on purpose
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.repo, self.home, self.bin = self.root / 'my repo', self.root / 'my home', self.root / 'bin'
        self.repo.mkdir(), self.home.mkdir(), self.bin.mkdir()
        shutil.copy(REPO / 'install.sh', self.repo)
        shutil.copytree(REPO / 'system', self.repo / 'system')
        shutil.copytree(REPO / 'plugins', self.repo / 'plugins', ignore=shutil.ignore_patterns('x86_64*'))
        self.config = self.home / '.config'
        log = f'echo "$(basename "$0") $*" >> "{self.root}/calls"\n'
        for name, body in {'cargo': CARGO, 'mv': MV, 'systemctl': '[ "$FAIL" != health ]', 'pgrep': '[ -n "$RUNNING" ]',
                           'opendeck': 'case "$FAIL $*" in load*sysmon*) exit 3;; esac'}.items():
            (self.bin / name).write_text('#!/bin/sh\n' + (log if name != 'mv' else '') + body + '\n')
            (self.bin / name).chmod(0o755)

    def run_it(self, *args, version='1', fail='', **env):
        env = {'HOME': str(self.home), 'PATH': f'{self.bin}:/usr/bin:/bin', 'VERSION': version, 'FAIL': fail, 'INSTALL_PAUSE': '0'} | env
        return subprocess.run([self.repo / 'install.sh', *args], env=env, capture_output=True, text=True, timeout=60, cwd='/')

    def installed(self, config=None):
        """The version of each installed plugin."""
        found = {}
        for n in NAMES:
            exe = (config or self.config) / f'opendeck/plugins/dev.deckplugins.{n}.sdPlugin/x86_64-unknown-linux-gnu/bin/opendeck-{n}'
            found[n] = exe.read_text().strip() if exe.exists() else None
        return found

    def all(self, version):
        return dict.fromkeys(NAMES, version)

    def calls(self):
        f = self.root / 'calls'
        return f.read_text() if f.exists() else ''

    def nothing_left_behind(self, config=None):
        self.assertEqual([p.name for p in (config or self.config).glob('opendeck/.deck*')], [])

    def test_install_twice(self):
        other = self.config / 'opendeck/plugins/someone.else.sdPlugin/file'
        other.parent.mkdir(parents=True), other.write_text('mine')
        for version in '1', '2':
            r = self.run_it(version=version)
            self.assertEqual((r.returncode, self.installed()), (0, self.all(version)), r.stderr)
        self.assertEqual(other.read_text(), 'mine')
        self.assertTrue((self.home / '.local/lib/opendeck/deck-health').exists())
        self.assertIn('enable --now deck-health.timer', self.calls())
        self.assertIn('--locked', self.calls())
        self.assertNotIn('opendeck --reload', self.calls())  # it isn't running
        self.nothing_left_behind()

    def test_packages_hold_only_the_plugin(self):
        (self.repo / 'plugins/dev.deckplugins.timer.sdPlugin/notes.txt').write_text('private')
        self.assertEqual(self.run_it().returncode, 0)
        names = subprocess.run(['bsdtar', '-tf', self.repo / 'dist/dev.deckplugins.timer.streamDeckPlugin'], capture_output=True, text=True).stdout
        self.assertIn('bin/opendeck-timer', names)
        self.assertNotIn('notes', names)

    def test_failures_keep_the_old_versions(self):
        self.assertEqual(self.run_it().returncode, 0)
        for fail in 'build', 'binary', 'replace':
            for f in (self.repo / 'target/release').glob('*'):
                f.unlink()
            r = self.run_it(version='2', fail=fail)
            self.assertNotEqual(r.returncode, 0, fail)
            self.assertEqual(self.installed(), self.all('1'), fail)
            self.nothing_left_behind()
        (self.repo / 'plugins/dev.deckplugins.weather.sdPlugin/manifest.json').write_text('{')
        self.assertNotEqual(self.run_it(version='2').returncode, 0)
        self.assertEqual(self.installed(), self.all('1'))

    def test_first_install_that_fails_leaves_nothing(self):
        self.assertNotEqual(self.run_it(fail='replace').returncode, 0)
        self.assertEqual(self.installed(), self.all(None))
        self.nothing_left_behind()

    def test_dry_run_changes_nothing(self):
        r = self.run_it('--dry-run', RUNNING='1')
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(list(self.home.iterdir()), [])
        self.assertNotIn('systemctl', self.calls())
        self.assertNotIn('--reload', self.calls())

    def test_options(self):
        self.assertEqual(self.run_it('--no-load', '--no-health', RUNNING='1').returncode, 0)
        self.assertEqual(self.installed(), self.all('1'))
        self.assertNotIn('systemctl', self.calls())
        self.assertNotIn('--reload', self.calls())
        self.assertFalse((self.home / '.local').exists())
        self.assertEqual(self.run_it('--nonsense').returncode, 2)

    def test_problems_are_reported(self):
        r = self.run_it(fail='load', RUNNING='1')
        self.assertIn("didn't load sysmon", r.stderr)
        self.assertEqual(self.calls().count('--reload-plugin'), 6)
        self.assertEqual((r.returncode, self.installed()), (1, self.all('1')))
        r = self.run_it(fail='health')
        self.assertIn('health check', r.stderr)
        self.assertEqual(r.returncode, 1)

    def test_config_folder(self):
        own = self.root / 'other config'
        self.assertEqual(self.run_it(XDG_CONFIG_HOME=str(own)).returncode, 0)
        self.assertEqual(self.installed(own), self.all('1'))
        self.assertTrue((own / 'systemd/user/deck-health.timer').exists())
        self.assertFalse(self.config.exists())
        self.assertNotEqual(self.run_it(XDG_CONFIG_HOME='relative').returncode, 0)


if __name__ == '__main__':
    unittest.main()
