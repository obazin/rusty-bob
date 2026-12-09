{
  description = "rusty-bob — pure-Rust coupling and change-history metrics for source repositories";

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
        name = "rusty-bob";
        src = ./.;

        # Dev shell only: Node.js to check and run the HTML report's script
        # (rusty-bob-cli/assets/report/report.js) outside a browser.
        extra = [ lib.pkgs.nodejs ];

        pname = "rusty-bob";
        version = workspace.package.version;

        meta = {
          description = "Dependency coupling report, dependency graph and git change-history metrics for a source tree";
          license = lib.pkgs.lib.licenses.mit;
          # The binary the rusty-bob-cli crate ships.
          mainProgram = "rusty-bob";
        };
      }
    );
}
