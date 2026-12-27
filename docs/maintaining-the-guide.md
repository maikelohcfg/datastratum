# Maintaining the user guide

[The public guide](https://maikelohcfg.github.io/datastratum/) uses VitePress. Keep user instructions in [the task guides](guide/README.md) and [engine pages](../site/pages.mjs). They remain readable at a GitHub tag. Contributor instructions, development plans and test reports stay in the repository.

## Build and inspect

Use the Node and pnpm versions in [package.json](../package.json). From the repository root run the following commands.

```sh
pnpm install --frozen-lockfile
python3 scripts/ci/check-doc-links.py
pnpm docs:build
pnpm docs:test
pnpm docs:preview
```

Open the local preview at the printed address under `/datastratum/`. The browser check uses Chromium. Point `CHROME_BIN` at an installed executable or install the matching browser with `pnpm --filter @datastratum/desktop exec playwright-core install chromium --only-shell`.

To repeat the guide and contextual help checks in WebKit, run `pnpm --filter @datastratum/desktop exec playwright-core install webkit`. After building the guide and desktop frontend, run `DATASTRATUM_TEST_WEBKIT=1 pnpm docs:test` and `DATASTRATUM_TEST_WEBKIT=1 pnpm desktop:test context-help` in a POSIX shell. Both use the same cases as Chromium.

[The catalog](../site/pages.mjs) lists every published page in navigation order. [Preparation](../scripts/docs/prepare.mjs) stages those files into the ignored `site/generated/` directory, rewrites repository links, and copies only referenced light and dark screenshots and the product icon. Build output lives under `site/.vitepress/dist/`. Never commit either directory.

The [pinned theme patch](../patches/vitepress@1.6.4.patch) keeps each sidebar group a single keyboard target and gives local search a dialog, combobox and selectable results. When upgrading VitePress, check whether upstream has fixed these roles. Verify Space, Enter, arrow keys and Escape before removing the patch.

Use relative Markdown links in the sources. Keep existing paths and heading IDs working for shipped desktop links. Check [the help topic list](../apps/desktop/src/help-topics.json) when moving a section. Each topic has a public HTML path, an optional fragment and short offline instructions. Mark the view, dialog or active panel with its static topic ID. Test the entry point with `pnpm desktop:build` then `pnpm desktop:test context-help`. [ADR-029](adr/0029-user-guide.md) describes the disclosure boundary.

## Capture a user journey

1. Use the synthetic browser hosts in [the desktop fixtures](../apps/desktop/scripts/docs-journeys.mjs) or [sample shop scenes](../apps/desktop/scripts/docs-screenshots.mjs). Start from an actual UI action. Wait for the expected state. Never attach to a user's profile or use customer screenshots.
2. Build the desktop and run `pnpm docs:pictures`. To refresh just the MongoDB example, use `DOCS_SCENES='^mongodb-fields$' pnpm docs:pictures`. Pass an output folder as the last argument for a comparison run.
3. Inspect both themes, including the edge of the screen, alerts and labels. Add a Markdown `picture` block like the one in [getting started](getting-started.md), with a dark source, light image and meaningful alt text. Explain what to do in text as well. The site uses the chosen theme and supports zoom.
4. Run the checks above. Review the rendered guide on a small screen and on a desktop. State where fixtures substitute for server, file picker, provider and operating system behavior.

## Publish and recover

[User guide](../.github/workflows/pages.yml) builds and tests pull requests with read access. Only a separate deployment job can publish the resulting static artifact. Set **Settings → Pages → Source** to **GitHub Actions**. Restrict the `github-pages` environment to branch `main` and release tags matching `v*.*.*`. No deployment token in repository secrets is needed.

- **Normal release** — Publish the reviewed draft in GitHub as described in [Releasing DataStratum](../RELEASING.md#3-review-and-publish). GitHub's [published event](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#release) covers stable releases and prereleases. The tag must match the package version. The workflow checks out that revision and labels its guide accordingly. Creating a draft or pushing to main leaves the public version unchanged.
- **First deployment** — In **Actions → User guide → Run workflow** choose **main**. This explicitly publishes a **Development** build. Use this only when you intend to expose current main. Subsequent releases replace it automatically.
- **Failed publication** — Inspect the failed step. Re-run the affected release workflow run for a transient error. A broken path or screenshot needs a code correction. Avoid changing the published tag. Check the live version and a desktop deep link after recovery.
- **Future unattended release tools** — Check how the release is published. [Events caused by a workflow's default token](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow) can be suppressed. The current draft workflow deliberately leaves publication to a person.

To check the release label locally, run `DOCS_RELEASE="v$(node -p 'require("./package.json").version')" pnpm docs:build`. This only builds files locally. The [verification record](verification/user-guide.md) distinguishes local tests from a real tagged deployment.
