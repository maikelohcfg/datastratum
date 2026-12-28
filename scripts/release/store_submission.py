"""Update only DataStratum's published x64 MSIX through the Store submission API.

Runs on main in a separate job. No installer runs here. Never print tokens,
upload URLs, HTTP bodies, account details or untrusted API error messages.
"""

import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import time
from urllib.parse import urlencode, urlsplit
from uuid import UUID
from zipfile import ZipFile

from msix import manifest, store_version
from store_release import resolve

PRODUCT = "9P0C4X1LM21P"
APP = f"https://manage.devcenter.microsoft.com/v1.0/my/applications/{PRODUCT}"
ACCEPTED = {"PreProcessing", "Certification", "PendingPublication", "Publishing", "Published", "Release"}


class StoreError(Exception):
    pass


def require(ok, message):
    if not ok:
        raise StoreError(message)


def report(message):
    print(message, flush=True)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            print(message, end="\n\n", file=summary)


def request(method, url, headers, data=None):
    """No redirects, proxies or retries. A timeout after a write is ambiguous."""
    parts = urlsplit(url)
    require(parts.scheme == "https" and parts.hostname and not parts.username and
            not parts.password and parts.port in (None, 443), "Expected an HTTPS endpoint")
    path = parts.path + ("?" + parts.query if parts.query else "")
    connection = http.client.HTTPSConnection(parts.hostname, timeout=180)
    try:
        connection.request(method, path, data, headers)
        response = connection.getresponse()
        service = {"manage.devcenter.microsoft.com": "Partner Center",
                   "login.microsoftonline.com": "Entra"}.get(
                       parts.hostname, "Azure upload" if method == "PUT" else "GitHub OIDC")
        require(200 <= response.status < 300, f"{service} {method} failed with HTTP {response.status}")
        body = response.read()
        return json.loads(body) if body else {}
    finally:
        connection.close()


def access_token():
    # Exchange this job's GitHub OIDC assertion for a Store-only access token.
    env = os.environ
    tenant, client = env.get("STORE_TENANT_ID"), env.get("STORE_CLIENT_ID")
    require(tenant and client, "Configure STORE_TENANT_ID and STORE_CLIENT_ID in microsoft-store")
    tenant, client = UUID(tenant), UUID(client)
    url = env["ACTIONS_ID_TOKEN_REQUEST_URL"]
    url += ("&" if "?" in url else "?") + urlencode({"audience": "api://AzureADTokenExchange"})
    oidc = request("GET", url, {"Authorization": "Bearer " + env["ACTIONS_ID_TOKEN_REQUEST_TOKEN"]})
    form = urlencode({
        "client_id": str(client), "grant_type": "client_credentials",
        "scope": "https://manage.devcenter.microsoft.com/.default",
        "client_assertion_type": "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
        "client_assertion": oidc["value"],
    })
    result = request("POST", f"https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token",
                     {"Content-Type": "application/x-www-form-urlencoded"}, form)
    return result["access_token"]


def upload(url, package):
    # SAS authorization is in the URL. Never send the Store token to storage.
    parts = urlsplit(url)
    require(parts.hostname and parts.hostname.endswith(".blob.core.windows.net") and
            parts.query and not parts.fragment, "Unexpected Store upload endpoint")
    with tempfile.TemporaryFile() as stream:
        with ZipFile(stream, "w") as archive:
            archive.write(package, package.name)
        size = stream.tell()
        stream.seek(0)
        request("PUT", url, {"x-ms-blob-type": "BlockBlob", "x-ms-version": "2021-12-02",
                             "Content-Length": str(size), "Content-Type": "application/zip"}, stream)


def verify_package(folder, version, identity, digest):
    expected = manifest(version, *identity).encode("utf-8")
    package = folder / f"DataStratum_{version}_x64.msix"
    require(list(folder.glob("*.msix")) == [package] and not package.is_symlink(),
            "Expected exactly one matching x64 package")
    with package.open("rb") as source:
        require(hashlib.file_digest(source, "sha256").hexdigest() == digest,
                "MSIX differs from the tested artifact")
    with ZipFile(package) as archive:
        names = [name.lower() for name in archive.namelist()]
        require(names.count("appxmanifest.xml") == 1 and "appxsignature.p7x" not in names and
                archive.read("AppxManifest.xml") == expected, "Unexpected Store manifest or signature")
    return package


def submission_id(info):
    value = str(info["id"])
    require(re.fullmatch(r"[0-9]{1,24}", value), "Unexpected submission ID")
    return value


def current_package(submission):
    packages = submission["applicationPackages"]
    require(len(packages) == 1, "Review the new package layout manually")
    package = packages[0]
    require(package["architecture"].lower() == "x64" and package["fileName"].lower().endswith(".msix")
            and package["fileStatus"] in {"Uploaded", "None"}, "Expected one existing x64 MSIX")
    return store_version(package["version"])


def english_listing(submission):
    listings = [entry.get("baseListing") for code, entry in submission["listings"].items()
                if code.lower() == "en-us"]
    require(len(listings) == 1 and isinstance(listings[0], dict), "Missing US English listing")
    return listings[0]


def stage_submission(draft, previous, package, tag):
    require(current_package(draft) == previous and draft["status"] == "PendingCommit",
            "The new Store draft does not match the published package")
    # Keep Microsoft's cloned listing, markets, ratings, pricing, images and settings.
    draft["applicationPackages"][0]["fileStatus"] = "PendingDelete"
    draft["applicationPackages"].append({
        "fileName": package.name, "fileStatus": "PendingUpload",
        "minimumDirectXVersion": "None", "minimumSystemRam": "None",
    })
    english_listing(draft)["releaseNotes"] = (
        f"DataStratum {tag[1:]}. Changes and known limitations are available at "
        f"https://github.com/maikelohcfg/datastratum/releases/tag/{tag}"
    )
    draft["notesForCertification"] = (
        f"DataStratum {tag[1:]} is a native Win32 database workbench using Tauri and WebView2. "
        "runFullTrust is required for the desktop, command-line client and local MCP companion. "
        "Launch DataStratum from Start. Choose a usage statistics preference and Continue. "
        "On Home choose Try a sample database, then View orders. The SQLite sample runs locally "
        "without an account, a database server or AI credentials. Press F1 for contextual help."
    )


def verify_draft(expected, actual):
    # Partner Center can refresh the SAS and generate package metadata. A concurrent
    # dashboard edit must not hitch a ride on this workflow's commit.
    def reviewed_fields(submission):
        fields = {key: value for key, value in submission.items()
                  if key not in {"fileUploadUrl", "statusDetails", "applicationPackages"}}
        fields["applicationPackages"] = sorted(
            (part["fileName"], part["fileStatus"], part.get("minimumDirectXVersion", "None"),
             part.get("minimumSystemRam", "None")) for part in submission["applicationPackages"]
        )
        return fields

    require(reviewed_fields(expected) == reviewed_fields(actual),
            "Store draft changed during upload. Inspect it before retrying.")


def submit(api, package, tag, version, identity, *, check_only):
    app = api("GET", "")
    require(app["id"].upper() == PRODUCT and app["packageIdentityName"] == identity[0]
            and app["publisherName"].upper() == identity[1].upper(), "Wrong Partner Center product or publisher")
    live_id = submission_id(app["lastPublishedApplicationSubmission"])
    live = api("GET", "/submissions/" + live_id)
    require(submission_id(live) == live_id and live["status"] == "Published",
            "Previous submission is not published")
    english_listing(live)
    previous = current_package(live)
    report(f"Live Store version {previous}. Candidate {version}.")
    if check_only:
        report("Read-only access verified. No submission requested.")
        return
    if previous == version:
        report("Already published. Nothing to submit.")
        return
    require(tuple(map(int, previous.split("."))) < tuple(map(int, version.split("."))),
            "Refusing to submit an older Store version")
    if app.get("pendingApplicationSubmission"):
        pending_id = submission_id(app["pendingApplicationSubmission"])
        pending = api("GET", "/submissions/" + pending_id)
        if pending["status"] in ACCEPTED and any(
            p.get("fileName") == package.name and p.get("fileStatus") != "PendingDelete"
            for p in pending["applicationPackages"]
        ):
            report(f"Submission {pending_id} already processing. No changes made.")
            return
        raise StoreError(f"Submission {pending_id} already exists. Check it before retrying.")
    report("Creating a Store submission. If interrupted, inspect Partner Center before retrying.")
    draft = api("POST", "/submissions")
    new_id = submission_id(draft)
    require(new_id != live_id, "Unexpected existing submission")
    report(f"Created submission {new_id}.")
    stage_submission(draft, previous, package, tag)
    path = "/submissions/" + new_id
    api("PUT", path, draft)
    upload(draft["fileUploadUrl"], package)
    verify_draft(draft, api("GET", path))
    api("POST", path + "/commit")
    for _ in range(40):
        state = api("GET", path + "/status")["status"]
        if state in ACCEPTED:
            report(f"Microsoft accepted {package.name}, submission {new_id}. Current status is {state}.")
            return
        if state not in {"PendingCommit", "CommitStarted"}:
            raise StoreError(f"Microsoft did not accept submission {new_id}. Check Partner Center.")
        time.sleep(15)
    raise StoreError(f"Commit for {new_id} is still unconfirmed. Check Partner Center before retrying.")


def main():
    env = os.environ
    require(env["GITHUB_REPOSITORY"] == "maikelohcfg/datastratum" and
            env["GITHUB_REF"] == "refs/heads/main" and env["GITHUB_EVENT_NAME"] == "workflow_dispatch",
            "Only the main-branch Store workflow can submit")
    mode, tag = env["MODE"], env["TAG"]
    require(mode in {"check", "submit"} and env["REVISION"] and env["RELEASE_ID"],
            "Invalid mode or missing source revision or release ID")
    version, _, _, digest, _ = resolve(tag, env["RELEASE_ID"], env["REVISION"])
    require(digest and digest == env["INSTALLER_DIGEST"], "Published installer changed after packaging")
    identity = (env["IDENTITY_NAME"], env["PUBLISHER"], env["PUBLISHER_DISPLAY_NAME"])
    package = verify_package(Path("store"), version, identity, env["PACKAGE_DIGEST"])
    token = access_token()

    def api(method, suffix, body=None):
        headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json"}
        return request(method, APP + suffix, headers, None if body is None else json.dumps(body).encode())

    submit(api, package, tag, version, identity, check_only=mode == "check")


if __name__ == "__main__":
    try:
        main()
    except StoreError as error:
        sys.exit(f"Store workflow stopped. {error}")
    except Exception as error:
        # Exception strings can contain signed upload URLs. Do not print them.
        sys.exit(f"Store workflow stopped ({type(error).__name__}). Check Partner Center before retrying.")
