"""Exercise release checks, OIDC and the Partner Center lifecycle entirely offline."""

from contextlib import chdir
from copy import deepcopy
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "release"))
import store_release as release
import store_submission as store

IDENTITY = ("Example.DataStratum", "CN=00000000-0000-0000-0000-000000000000", "Example")
SHA = "a" * 40
TAG = "v0.1.4"
VERSION = "1.1.4.0"
NAME = "DataStratum_0.1.4_x64-setup.exe"
UPLOAD = "https://test.blob.core.windows.net/archive?sig=example"
REPO = "maikelohcfg/datastratum"


class Release(unittest.TestCase):
    def test_tags(self):
        self.assertEqual(release.release_version(TAG), VERSION)
        self.assertEqual(release.release_version("v1.0.0"), "2.0.0.0")
        for tag in ("0.1.4", "main", "v01.1.4", "v0.1.4-rc.1", "v0.1.4\nmode=submit"):
            with self.assertRaises(release.VersionError):
                release.release_version(tag)

    def test_release_binding(self):
        published = dict(id=42, draft=False, published_at="today", tag_name=TAG, prerelease=True,
                         assets=[dict(name=NAME, state="uploaded", digest="sha256:test")])
        for event_id, sha, fields in (("43", SHA, {}), ("42", "b"*40, {}), ("42", SHA, {"draft": True}),
                                      ("42", SHA, {"assets": []}), ("42", SHA, {"tag_name": "v1.0.0"}),
                                      ("42", SHA, {"published_at": None}), ("42", SHA, {})):
            with patch.dict(os.environ, GITHUB_REPOSITORY=REPO), patch.object(release.subprocess, "run"), \
                 patch.object(release, "command", side_effect=[json.dumps(published | fields), SHA,
                                                              '{"version":"0.1.4"}']):
                if fields or sha != SHA or event_id != "42":
                    with self.assertRaises(ValueError):
                        release.resolve(TAG, event_id, sha)
                else:
                    self.assertEqual(release.resolve(TAG), (VERSION, SHA, NAME, "sha256:test", "42"))

    def test_federated_exchange(self):
        tenant = "11111111-1111-1111-1111-111111111111"
        with patch.dict(os.environ, STORE_TENANT_ID=tenant, STORE_CLIENT_ID=tenant,
                        ACTIONS_ID_TOKEN_REQUEST_URL="https://example.test/oidc?x=a",
                        ACTIONS_ID_TOKEN_REQUEST_TOKEN="job"), patch.object(
                            store, "request", side_effect=[{"value": "assertion"}, {"access_token": "store"}]
                        ) as request:
            self.assertEqual(store.access_token(), "store")
            get, post = request.call_args_list
            self.assertIn("&audience=api%3A%2F%2FAzureADTokenExchange", get.args[1])
            self.assertEqual(post.args[1], f"https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token")
            form = parse_qs(post.args[3])
            self.assertEqual(form["client_assertion"], ["assertion"])
            self.assertEqual(form["scope"], ["https://manage.devcenter.microsoft.com/.default"])
            self.assertNotIn("client_secret", form)


class Submission(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.enterContext(chdir(tmp.name))
        self.package = Path("store") / f"DataStratum_{VERSION}_x64.msix"
        self.package.parent.mkdir()
        with ZipFile(self.package, "w") as archive:
            archive.writestr("AppxManifest.xml", store.manifest(VERSION, *IDENTITY))
        self.env = self.enterContext(patch.dict(
            os.environ, GITHUB_REPOSITORY=REPO, GITHUB_REF="refs/heads/main", GITHUB_EVENT_NAME="workflow_dispatch",
            REVISION=SHA, RELEASE_ID="42", MODE="submit", TAG=TAG, INSTALLER_DIGEST="sha256:test",
            IDENTITY_NAME=IDENTITY[0], PUBLISHER=IDENTITY[1], PUBLISHER_DISPLAY_NAME=IDENTITY[2],
            PACKAGE_DIGEST=hashlib.sha256(self.package.read_bytes()).hexdigest()))
        self.enterContext(patch.object(store, "report"))
        self.enterContext(patch.object(store.time, "sleep"))
        self.resolve = self.enterContext(patch.object(store, "resolve", return_value=(VERSION, SHA, NAME,
                                                                                   "sha256:test", "42")))
        self.token = self.enterContext(patch.object(store, "access_token", return_value="test"))
        self.enterContext(patch.object(store, "request", side_effect=self.request))
        self.app = dict(id=store.PRODUCT, packageIdentityName=IDENTITY[0], publisherName=IDENTITY[1],
                        lastPublishedApplicationSubmission={"id": "1"})
        self.live = dict(id="1", status="Published", automaticBackupEnabled=False, targetPublishMode="Immediate",
                         pricing={"priceId": "Free"}, listings={"en-US": {"baseListing": {"description": "test"}}},
                         applicationPackages=[dict(architecture="X64", fileName="old.msix",
                                                   fileStatus="Uploaded", version="1.1.3.0")])
        self.draft = None
        self.after_upload = lambda: None
        self.calls = []
        self.states = iter(["CommitStarted", "PreProcessing"])

    def request(self, method, url, headers, data=None):
        if url == UPLOAD:
            self.calls.append("upload")
            self.assertNotIn("Authorization", headers)
            self.assertEqual(headers["x-ms-blob-type"], "BlockBlob")
            with ZipFile(data) as archive:
                self.assertEqual(archive.namelist(), [self.package.name])
                self.assertEqual(archive.read(self.package.name), self.package.read_bytes())
            self.after_upload()
            return {}
        self.assertEqual(headers["Authorization"], "Bearer test")
        self.assertTrue(url.startswith(store.APP))
        call = method + url[len(store.APP):]
        self.calls.append(call)
        if call == "GET":
            return self.app
        if call == "GET/submissions/1":
            return self.live
        if call == "POST/submissions":
            return deepcopy(self.live) | dict(id="2", status="PendingCommit", fileUploadUrl=UPLOAD)
        if call == "PUT/submissions/2":
            self.draft = json.loads(data)
            return {}
        if call == "GET/submissions/2":
            return deepcopy(self.draft)
        if call == "POST/submissions/2/commit":
            return {}
        if call == "GET/submissions/2/status":
            return {"status": next(self.states)}
        self.fail(call)

    def test_main(self):
        store.main()
        self.resolve.assert_called_once_with(TAG, "42", SHA)
        self.assertEqual(self.calls, ["GET", "GET/submissions/1", "POST/submissions", "PUT/submissions/2",
                                      "upload", "GET/submissions/2", "POST/submissions/2/commit",
                                      "GET/submissions/2/status", "GET/submissions/2/status"])
        for key in ("pricing", "automaticBackupEnabled", "targetPublishMode"):
            self.assertEqual(self.draft[key], self.live[key])
        self.assertIn(TAG, store.english_listing(self.draft)["releaseNotes"])
        self.assertEqual(store.english_listing(self.draft)["description"], "test")
        old, new = self.draft["applicationPackages"]
        self.assertEqual(old["fileStatus"], "PendingDelete")
        self.assertEqual((new["fileStatus"], new["fileName"]), ("PendingUpload", self.package.name))

    def test_refuse_before_oidc(self):
        for key in ("GITHUB_EVENT_NAME", "GITHUB_REPOSITORY", "GITHUB_REF", "MODE", "INSTALLER_DIGEST",
                    "PACKAGE_DIGEST", "IDENTITY_NAME", "PUBLISHER_DISPLAY_NAME"):
            with patch.dict(os.environ, {key: "changed"}), self.assertRaises(store.StoreError):
                store.main()
        self.token.assert_not_called()

    def test_read_only(self):
        self.env["MODE"] = "check"
        store.main()
        self.assertEqual(self.calls, ["GET", "GET/submissions/1"])

    def test_no_replacement_or_downgrade(self):
        self.live["applicationPackages"][0]["version"] = VERSION
        store.main()
        self.live["applicationPackages"][0]["version"] = "1.1.10.0"
        with self.assertRaises(store.StoreError):
            store.main()
        self.assertTrue(all(c.startswith("GET") for c in self.calls))

    def test_pending(self):
        self.app["pendingApplicationSubmission"] = {"id": "2"}
        self.draft = dict(status="Certification", applicationPackages=[{"fileName": self.package.name}])
        store.main()
        for status in ("PendingCommit", "CertificationFailed", "CommitStarted"):
            self.draft["status"] = status
            with self.assertRaises(store.StoreError):
                store.main()
        self.assertTrue(all(c.startswith("GET") for c in self.calls))

    def test_wrong_publisher(self):
        self.app["publisherName"] = "Other"
        with self.assertRaises(store.StoreError):
            store.main()
        self.assertEqual(self.calls, ["GET"])

    def test_draft_changed_during_upload(self):
        for change in (lambda: self.draft["applicationPackages"][1].update(fileName="other.msix"),
                       lambda: self.draft.update(automaticBackupEnabled=True),
                       lambda: self.draft.update(status="CommitStarted")):
            self.after_upload = change
            with self.assertRaisesRegex(store.StoreError, "draft changed"):
                store.main()
            self.assertNotIn("POST/submissions/2/commit", self.calls)

    def test_interrupted_upload(self):
        def timeout():
            raise TimeoutError()
        self.after_upload = timeout
        with self.assertRaises(TimeoutError):
            store.main()
        self.assertEqual(self.calls.count("upload"), 1)
        self.assertEqual(self.calls[-1], "upload")

    def test_bad_upload_target(self):
        with self.assertRaises(store.StoreError):
            store.upload("https://test.blob.core.windows.net.example.test/path?sig=test", self.package)
        self.assertEqual(self.calls, [])

    def test_commit_failure(self):
        self.states = iter(["CommitFailed"])
        with self.assertRaises(store.StoreError):
            store.main()
        self.assertEqual(self.calls.count("POST/submissions/2/commit"), 1)


if __name__ == "__main__":
    unittest.main()
