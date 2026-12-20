"""CLI tests on a synthetic hwmon tree and a stand-in broker; no host fan is written."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / 'target/release/apple-silicon-thermals'
HELPER = ROOT / 'helper.sh'


class Cli(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='ast-cli-')
        self.root = Path(self.tmp.name)
        self.hw = self.root / 'sys/class/hwmon/hwmon7'
        # Two fans with different ranges, as on a 14" M1 Pro.
        attrs = {'name': 'macsmc_hwmon\n',
                 'fan1_input': '2100\n', 'fan1_min': '1199\n', 'fan1_max': '5798\n',
                 'fan1_target': '0\n', 'fan1_label': 'Left\n',
                 'fan2_input': '2300\n', 'fan2_min': '1199\n', 'fan2_max': '6241\n',
                 'fan2_target': '3000\n',
                 'temp1_label': 'NAND Flash Temperature\n', 'temp1_input': '44864\n',
                 'temp2_label': 'Charge Regulator Temp\n', 'temp2_input': '46093\n',
                 'temp3_label': 'Battery Temperature\n', 'temp3_input': '38001\n',
                 'power1_input': '16615781\n'}
        for name, value in attrs.items():
            self.put(self.hw / name, value)
        self.put(self.root / 'sys/class/hwmon/hwmon0/name', 'other\n')
        self.put(self.root / 'sys/module/macsmc_hwmon/parameters/fan_control', 'Y\n')
        self.put(self.root / 'proc/device-tree/model', 'Apple MacBook Pro (14-inch, M1 Pro, 2021)\0')
        self.broker = self.root / 'broker'
        self.put(self.broker, '#!/bin/sh\n[ ! -e "$AST_TEST_BROKER_FAIL" ] || { echo denied >&2; exit 7; }\n'
                 'printf "%s\\n" "$1" >> "$AST_TEST_BROKER_LOG"\n')
        self.broker.chmod(0o755)
        self.env = dict(os.environ, AST_BROKER=str(self.broker),
                        AST_TEST_BROKER_LOG=str(self.root / 'broker.log'),
                        AST_TEST_BROKER_FAIL=str(self.root / 'broker-fail'),
                        AST_HWMON_ROOT=str(self.root / 'sys/class/hwmon'),
                        AST_SYS_ROOT=str(self.root))

    def tearDown(self):
        self.tmp.cleanup()

    def put(self, path, text):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def run_cli(self, *args, ok=True):
        result = subprocess.run([str(BIN), *args], env=self.env, text=True, capture_output=True)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        return result

    def helper_get(self):
        """helper.sh pointed at the synthetic tree by rewriting its absolute paths."""
        script = HELPER.read_text()
        for prefix in ('/sys/', '/proc/'):
            script = script.replace(prefix, f'{self.root}{prefix}')
        script = script.replace('/usr/local/libexec/apple-silicon-fan-control', str(self.broker))
        patched = self.root / 'helper.sh'
        patched.write_text(script)
        patched.chmod(0o755)
        return subprocess.run([str(patched), 'get'], text=True, capture_output=True, check=True).stdout

    def broker_calls(self):
        log = self.root / 'broker.log'
        return log.read_text().split() if log.exists() else []

    def test_get_keeps_per_fan_bounds(self):
        data = json.loads(self.run_cli('get').stdout)
        self.assertEqual((data['fan_count'], data['fan_min'], data['fan_max']), (2, 1199, 6241))
        self.assertEqual(data['fan_rpm'], 2300)
        self.assertEqual(data['fan_target'], 3000)
        self.assertTrue(data['manual_mode'])
        self.assertTrue(data['fan_control_enabled'])
        self.assertEqual([(f['index'], f['label'], f['min'], f['max']) for f in data['fans']],
                         [(1, 'Left', 1199, 5798), (2, 'Fan 2', 1199, 6241)])
        self.assertEqual(data['sensors'], {'nand': 44.9, 'battery': 38.0, 'regulator': 46.1, 'wifi': 0})
        self.assertEqual((data['max_temp'], data['power_watts']), (46.1, 16.62))

    def test_get_is_byte_identical_to_helper_sh(self):
        self.assertEqual(self.run_cli('get').stdout, self.helper_get())
        # The same holds for no fans, a malformed attribute, and a missing driver.
        for path in self.hw.glob('fan2_*'):
            path.unlink()
        self.put(self.hw / 'fan1_min', 'abc\n')
        self.assertEqual(self.run_cli('get').stdout, self.helper_get())
        self.put(self.hw / 'name', 'other\n')
        self.assertEqual(self.run_cli('get').stdout, self.helper_get())

    def test_get_matches_helper_sh_on_quirky_trees(self):
        # A zero minimum is "unset" for helper.sh, so a later fan replaces it.
        self.put(self.hw / 'fan1_min', '0\n')
        self.assertEqual(self.run_cli('get').stdout, self.helper_get())
        # Negative temperatures: missing sensors count as 0 in max_temp.
        for name in ('temp2', 'temp3'):
            (self.hw / f'{name}_label').unlink()
            (self.hw / f'{name}_input').unlink()
        self.put(self.hw / 'temp1_input', '-5000 \n')
        self.assertEqual(self.run_cli('get').stdout, self.helper_get())
        # awk reads nan and inf as 0; they must not reach the JSON.
        self.put(self.hw / 'temp1_input', 'nan\n')
        self.put(self.hw / 'power1_input', 'inf\n')
        self.assertEqual(self.run_cli('get').stdout, self.helper_get())
        # Ten fans: helper.sh's glob lists fan10 before fan2.
        for index in range(3, 11):
            self.put(self.hw / f'fan{index}_input', f'{index}00\n')
        self.assertEqual(self.run_cli('get').stdout, self.helper_get())

    def test_get_without_fan_control_support(self):
        self.env['AST_BROKER'] = str(self.root / 'absent')
        self.assertFalse(json.loads(self.run_cli('get').stdout)['fan_control_enabled'])

    def test_set_sends_the_value_to_the_broker_unclamped(self):
        self.run_cli('set', '1500')
        self.run_cli('set', 'auto')
        self.run_cli('set')
        self.assertEqual(self.broker_calls(), ['1500', 'auto', 'auto'])
        self.assertEqual(json.loads(self.run_cli('get').stdout)['fan_count'], 2)

    def test_set_rejects_bad_targets_before_the_broker(self):
        for bad in ('0', '999', '8000', '12345', 'fast'):
            result = self.run_cli('set', bad, ok=False)
            self.assertIn('Invalid target', result.stderr)
        self.assertEqual(self.broker_calls(), [])

    def test_set_passes_the_broker_exit_code_through(self):
        self.put(self.root / 'broker-fail', '')
        result = subprocess.run([str(BIN), 'set', '4000'], env=self.env, text=True, capture_output=True)
        self.assertEqual(result.returncode, 7)
        self.assertIn('denied', result.stderr)

    def test_set_without_a_broker_fails(self):
        self.env['AST_BROKER'] = str(self.root / 'absent')
        self.assertIn('not installed', self.run_cli('set', '4000', ok=False).stderr)

    def test_unknown_command_prints_usage(self):
        self.assertIn('Usage:', self.run_cli('curve', 'on', ok=False).stderr)


if __name__ == '__main__':
    unittest.main()
