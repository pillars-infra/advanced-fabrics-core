import os
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]

class RegistryTargetsTest(unittest.TestCase):
    def test_transferred_repository_and_case_normalization(self):
        for repository in ('pillars-infra/advanced-fabrics-core', 'Pillars-Infra/Advanced-Fabrics-Core'):
            result = subprocess.run(['bash', str(ROOT/'scripts/registry-targets.sh')], env={**os.environ, 'GITHUB_REPOSITORY': repository}, capture_output=True, text=True, check=True)
            self.assertEqual(result.stdout, 'image=ghcr.io/pillars-infra/advanced-fabrics-core\ncharts=ghcr.io/pillars-infra/charts\n')

    def test_missing_or_unsafe_repository_is_rejected(self):
        for repository in ('', 'owner/repo;echo injected', 'https://example.invalid/repo'):
            result = subprocess.run(['bash', str(ROOT/'scripts/registry-targets.sh')], env={**os.environ, 'GITHUB_REPOSITORY': repository}, capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, '')
