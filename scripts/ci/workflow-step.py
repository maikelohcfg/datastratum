"""Print the shell script of one workflow step, so tests can run it as written.

    python3 scripts/ci/workflow-step.py .github/workflows/native.yml "Decide from the changed files" > step.sh

Reads the workflow as text, without a YAML library: the step is found by its
exact `- name:` line, which must occur once, and its `run: |` block is printed
without its indentation. The first output line is a comment naming the shell
the workflow runs it with: `bash -eo pipefail` for `shell: bash`, otherwise
GitHub's Linux default, `bash -e`.
"""

import sys


def step_script(text, name):
    lines = text.splitlines()
    starts = [i for i, line in enumerate(lines) if line.strip() == f"- name: {name}"]
    if len(starts) != 1:
        raise SystemExit(f"Expected one step named {name!r}, found {len(starts)}")
    start = starts[0]
    step_indent = len(lines[start]) - len(lines[start].lstrip())
    key_indent = step_indent + 2
    shell = "bash -e"
    body = None
    i = start + 1
    while i < len(lines):
        line = lines[i]
        indent = len(line) - len(line.lstrip())
        if line.strip() and indent <= step_indent:
            break
        if indent == key_indent and line.strip() == "shell: bash":
            shell = "bash -eo pipefail"
        if indent == key_indent and line.strip() == "run: |":
            body = []
            i += 1
            while i < len(lines) and (not lines[i].strip() or len(lines[i]) - len(lines[i].lstrip()) > key_indent):
                body.append(lines[i][key_indent + 2:])
                i += 1
            continue
        i += 1
    if body is None:
        raise SystemExit(f"Step {name!r} has no `run: |` block")
    return shell, "\n".join(body).rstrip("\n") + "\n"


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    with open(sys.argv[1], encoding="utf-8") as workflow:
        shell, script = step_script(workflow.read(), sys.argv[2])
    sys.stdout.write(f"# shell: {shell}\n{script}")
