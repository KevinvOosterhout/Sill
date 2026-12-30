# Contributing to Sill

Start with the [build instructions](README.md#build-from-source). Keep the locked dependencies and local eframe patch. Use a disposable project for testing changes to files, Git, task execution, and recovery. Set `SILL_CONFIG_DIR` to a new temporary directory to keep test settings and recovery journals separate.

## Report a problem

[Open a bug report](https://github.com/KevinvOosterhout/Sill/issues/new?template=bug_report.yml) with your OS and architecture, Sill version or commit, launch method, and the smallest steps that reproduce it. Include expected and actual behavior. Remove private paths, tokens, and project data. For sensitive reports use the [private reporting guidance](SECURITY.md).

## Suggest a feature

[Open a feature request](https://github.com/KevinvOosterhout/Sill/issues/new?template=feature_request.yml) describing what you want to do and how you would like Sill to help.

## Submit a change

We welcome AI-assisted pull requests. As with any contribution, please review and test your changes before submitting them.

1. Fork the repository and create a branch. Keep each change focused on one workflow.
2. Add a regression test. For a menu action, test discovery, keyboard access, error recovery, and focus returning to the editor.
3. Run the checks below. Run the relevant [integration checks](docs/testing.md#integration-checks) and [performance checks](docs/benchmarks.md#performance-regression-checks).
4. Open a pull request describing the user-visible change, checks run, and anything you could not verify. Update the [user guide](docs/user-guide.md) for changed commands or setup.

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

Submit only material you have permission to contribute under GPL-3.0-only. Preserve third-party attribution and document new dependencies or bundled assets in [third-party notices](THIRD_PARTY.md).
