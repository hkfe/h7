# devbox-scheduler and devbox-job, built from infra/devboxes/shared/scheduler.
{ lib, python3Packages }:

python3Packages.buildPythonApplication {
  pname = "devbox-scheduler";
  version = "0.1.0";
  pyproject = true;

  src = lib.cleanSource ../scheduler;

  build-system = [ python3Packages.setuptools ];

  # The unit tests run in CI with `python -m unittest`; the VM test
  # covers the installed daemon. Here we only check that it imports.
  doCheck = false;
  pythonImportsCheck = [ "devbox_scheduler" ];

  meta = {
    description = "Build scheduler and devbox-job client for the H7 devbox";
    mainProgram = "devbox-scheduler";
    platforms = lib.platforms.linux;
  };
}
