# Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## Scope

This policy covers Windows release artifacts built from this repository through GitHub Actions, including the application executable, uninstaller, and NSIS installer.

## Team roles

Pipit Mail is currently maintained by [WoChen5770](https://github.com/WoChen5770):

- **Authors/Committers:** [WoChen5770](https://github.com/WoChen5770)
- **Reviewers:** [WoChen5770](https://github.com/WoChen5770) reviews every pull request from non-committers before merge.
- **Approvers:** [WoChen5770](https://github.com/WoChen5770) approves every signing request before a release is signed.

All maintainers use multi-factor authentication for GitHub and SignPath accounts.

## Release process

1. Changes are built and tested by the GitHub Actions workflow in `.github/workflows/ci.yml`.
2. A release tag is created from the verified `main` branch.
3. Windows artifacts produced by that workflow are submitted to SignPath.io for signing.
4. Signing requests are approved by the project approver, and the signed artifacts are attached to the corresponding GitHub Release.

## Privacy policy

<https://pipit.jaycq.com/privacy/>

Pipit Mail is local-first. It does not transfer information to other networked systems unless specifically requested by the user or the person installing or operating it (for example, when the user configures an email account, enables translation or summaries, or downloads remote images).
