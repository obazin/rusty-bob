{
  description = "codebase-quality-metrics — pure-Rust coupling and change-history metrics for source repositories";

  # The toolchain pin lives in rust-projects, not here. Do not add a
  # rust-toolchain.toml: the dev shell materializes the shared one at the
  # project root so rustup and Nix agree, and there is only ever one pin to bump.
  inputs.rust-projects.url = "github:obazin/rust-projects";

  outputs =
    { rust-projects, ... }:
    rust-projects.forEachSystem (
      lib:
      let
        # Virtual manifest — no [package] to read pname/version from, so the
        # version comes from the workspace table rather than a second copy.
        workspace = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace;
      in
      lib.mkRustProject {
        name = "codebase-quality-metrics";
        src = ./.;

        pname = "codebase-quality-metrics";
        version = workspace.package.version;

        meta = {
          description = "Dependency coupling report, dependency graph and git change-history metrics for a source tree";
          # The binary the codebase-quality-metrics-cli crate ships.
          mainProgram = "codebase-quality-metrics";
        };
      }
    );
}
