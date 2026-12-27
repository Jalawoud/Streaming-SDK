"""Exercise the production publisher without credentials or network access."""
from datetime import datetime, timezone
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import serialization

import release as r


class Publisher(unittest.TestCase):
    repo = 'owner/app'
    sha = 'a' * 40
    now = 1800000000

    def setUp(self):
        self.keys = {name: r.Ed25519PrivateKey.generate() for name in r.DAYS}
        self.pins = dict(repository=self.repo, keys={k: v.public_key().public_bytes(
            serialization.Encoding.Raw, serialization.PublicFormat.Raw).hex()
            for k, v in self.keys.items()}, modules=[
                dict(id='host.input', contract='map/1', targets=['any'])])
        self.releases = {}
        self.assets = {}
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.payload = self.directory / 'host.input--any.bin'
        self.payload.write_bytes(b'[123]')
        mock = patch.object(r, 'gh', self.upload)
        mock.start()
        self.addCleanup(mock.stop)

    def api(self, path, method='GET', **obj):
        if path == 'commits/main':
            return dict(sha=self.sha)
        if method == 'PATCH':
            return
        self.assertEqual((path, method), ('releases', 'POST'))
        tag = obj['tag_name']
        self.assets[tag] = {}
        self.releases[tag] = dict(id=tag, draft=False, **obj)
        return self.releases[tag]

    def pages(self, path):
        if path == 'releases':
            return self.releases.values()
        return self.assets[path.split('/')[1]].values()

    def read(self, asset):
        return asset['data']

    def upload(self, command, operation, tag, file, *args):
        self.assertEqual((command, operation), ('release', 'upload'))
        data = Path(file).read_bytes()
        name = Path(file).name
        self.assertEqual(name in self.assets[tag], '--clobber' in args)
        timestamp = datetime.fromtimestamp(self.now + 60, timezone.utc).isoformat()
        self.assets[tag][name] = dict(data=data, size=len(data), name=name,
                                      state='uploaded', created_at=timestamp)

    def run_job(self, channel, offset=0):
        r.publish(self, self.pins, channel, self.sha, self.keys[channel],
                  self.directory, self.now + offset)
        data = self.assets['modules-' + channel]['latest.json']['data']
        return r.catalog(self.pins, channel, data)

    def test_promotion_waits_for_upload_and_preserves_payload_and_version(self):
        original, modules = self.run_job('canary')
        self.payload.unlink()
        self.assertEqual(self.run_job('canary'), (original, modules))
        self.sha = 'b' * 40
        for channel in ['pre-release', 'stable']:
            offset = r.DAYS[channel] * r.DAY + 60
            self.assertEqual(self.run_job(channel, offset - 1)[1], {})
            index, promoted = self.run_job(channel, offset)
            self.assertEqual(index['source'], original['source'])
            self.assertEqual(modules, promoted)
            self.assertEqual(self.assets['modules-' + channel][r.digest(b'[123]')]['data'], b'[123]')
            self.assertEqual(self.run_job(channel, offset + 10), (index, promoted))

    def test_unchanged_version(self):
        first = self.run_job('canary')[1]
        self.sha = 'b' * 40
        self.assertEqual(self.run_job('canary', 100)[1], first)

    def test_missing_artifact(self):
        self.payload.unlink()
        with self.assertRaises(ValueError):
            self.run_job('canary')
        self.assertFalse(self.releases)

    def test_corrupt_payload(self):
        self.run_job('canary')
        self.assets['modules-canary'][r.digest(b'[123]')]['data'] = b'[456]'
        with self.assertRaises(ValueError):
            self.run_job('stable', 15 * r.DAY)
        self.assertNotIn('modules-stable', self.releases)

    def test_wrong_key(self):
        self.keys['canary'] = self.keys['stable']
        with self.assertRaises(InvalidSignature):
            self.run_job('canary')
        self.assertFalse(self.releases)


if __name__ == '__main__':
    unittest.main()
