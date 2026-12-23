"""Checks for the devbox Terraform.

The real test is `terraform fmt -check -recursive` plus
`terraform init -backend=false && terraform validate`. Those run here when a
`terraform` binary is on PATH (or named by $TERRAFORM) and are skipped
otherwise. The static checks below always run and pin the safety rules from
the devbox plan: no public IP on the box, no inbound rules, narrow roles, the
exact outputs other tasks read, and no committed secrets or backend values.

Run: python -m unittest discover -s infra/devbox/terraform/tests
"""

import os
import re
import shutil
import subprocess
import unittest
from pathlib import Path

TF_DIR = Path(__file__).resolve().parent.parent
BOOTSTRAP_DIR = TF_DIR / "bootstrap"

ROOT_FILES = [
    "versions.tf",
    "providers.tf",
    "variables.tf",
    "main.tf",
    "network.tf",
    "vm.tf",
    "identity.tf",
    "roles.tf",
    "tailscale.tf",
    "budget.tf",
    "outputs.tf",
    "backend.tf",
    "terraform.tfvars.example",
]

SHARED_OUTPUTS = {
    "resource_group",
    "vm_name",
    "subscription_id",
    "tailscale_host",
    "startstop_client_id",
    "tenant_id",
}


def read(path):
    return Path(path).read_text(encoding="utf-8")


def all_tf(directory=TF_DIR):
    return "\n".join(read(p) for p in sorted(directory.glob("*.tf")))


def blocks(text, kind, type_name=None):
    """Return the bodies of `kind "type_name" "name" { ... }` blocks, or of
    `kind "name" { ... }` blocks when type_name is None, keyed by name."""
    found = {}
    if type_name is None:
        pattern = re.compile(r'^%s\s+"([^"]+)"\s*\{' % kind, re.M)
    else:
        pattern = re.compile(r'^%s\s+"%s"\s+"([^"]+)"\s*\{' % (kind, re.escape(type_name)), re.M)
    for m in pattern.finditer(text):
        depth, i = 1, m.end()
        while depth and i < len(text):
            depth += {"{": 1, "}": -1}.get(text[i], 0)
            i += 1
        found[m.group(1)] = text[m.end() : i - 1]
    return found


def terraform_bin():
    return os.environ.get("TERRAFORM") or shutil.which("terraform")


class FilesTest(unittest.TestCase):
    def test_planned_files_exist(self):
        for name in ROOT_FILES:
            self.assertTrue((TF_DIR / name).is_file(), name)
        self.assertTrue(list(BOOTSTRAP_DIR.glob("*.tf")), "bootstrap/*.tf")

    def test_backend_is_partial_and_values_are_gitignored(self):
        backend = read(TF_DIR / "backend.tf")
        self.assertRegex(backend, r'backend\s+"azurerm"\s*\{\s*\}')
        ignore = read(TF_DIR / ".gitignore").split()
        for entry in ["backend.hcl", "*.tfvars", ".terraform/", "*.tfstate", "*.tfstate.*"]:
            self.assertIn(entry, ignore)
        self.assertFalse((TF_DIR / "backend.hcl").exists())
        self.assertTrue((TF_DIR / "backend.hcl.example").is_file())

    def test_oauth_client_is_not_in_the_tfvars_example(self):
        example = read(TF_DIR / "terraform.tfvars.example")
        self.assertNotRegex(example, r"(?m)^tailscale_oauth_client_(id|secret)\s*=")
        self.assertIn("TF_VAR_tailscale_oauth_client_secret", example)

    def test_no_secrets_in_examples(self):
        for name in ["terraform.tfvars.example", "backend.hcl.example"]:
            text = read(TF_DIR / name)
            self.assertNotRegex(text, r"tskey-[A-Za-z0-9]", name)
            self.assertNotRegex(text, r"-----BEGIN", name)


class SafetyTest(unittest.TestCase):
    def setUp(self):
        self.tf = all_tf()

    def test_region_defaults_to_east_us(self):
        # The F-series v6 quota is approved in East US.
        loc = blocks(self.tf, "variable")["location"]
        self.assertIn('default     = "eastus"', loc)
        boot = blocks(read(BOOTSTRAP_DIR / "main.tf"), "variable")["location"]
        self.assertIn('default     = "eastus"', boot)

    def test_vm_default_is_amd_f_series_v6_32_cores(self):
        size = blocks(self.tf, "variable")["vm_size"]
        self.assertIn('default     = "Standard_F32as_v6"', size)

    def test_vm_is_generation_2_with_nvme_disks(self):
        # v6 sizes boot only Generation 2 images and have no SCSI controller.
        vm = blocks(self.tf, "resource", "azurerm_linux_virtual_machine")["box"]
        self.assertRegex(vm, r'disk_controller_type\s*=\s*"NVMe"')
        image = blocks(self.tf, "variable")["ubuntu_image"]
        self.assertRegex(image, r'sku\s*=\s*"22_04-lts-gen2"')
        # storage.nix finds the data disk at /dev/disk/by-lun/1.
        attach = blocks(self.tf, "resource", "azurerm_virtual_machine_data_disk_attachment")["data"]
        self.assertRegex(attach, r"lun\s*=\s*1\n")

    def test_host_key_is_in_the_user_data(self):
        # The NixOS side reads the host key from IMDS userData (identity.nix);
        # custom_data only reaches Ubuntu.
        vm = blocks(self.tf, "resource", "azurerm_linux_virtual_machine")["box"]
        self.assertRegex(
            vm, r"user_data\s*=\s*base64encode\(tls_private_key\.host\.private_key_openssh\)"
        )

    def test_box_has_no_public_ip(self):
        nics = blocks(self.tf, "resource", "azurerm_network_interface")
        self.assertEqual(len(nics), 1)
        for body in nics.values():
            self.assertNotIn("public_ip_address_id", body)
        ips = blocks(self.tf, "resource", "azurerm_public_ip")
        # The only public IP is the NAT gateway's, for outbound traffic.
        self.assertEqual(list(ips), ["nat"])
        assoc = blocks(self.tf, "resource", "azurerm_nat_gateway_public_ip_association")
        self.assertTrue(assoc)

    def test_nsg_denies_all_inbound_and_allows_none(self):
        nsgs = blocks(self.tf, "resource", "azurerm_network_security_group")
        self.assertEqual(len(nsgs), 1)
        body = next(iter(nsgs.values()))
        rules = re.findall(r"security_rule\s*\{(.*?)\n  \}", body, re.S)
        self.assertTrue(rules)
        inbound = [r for r in rules if re.search(r'direction\s*=\s*"Inbound"', r)]
        self.assertTrue(inbound)
        for rule in inbound:
            self.assertRegex(rule, r'access\s*=\s*"Deny"')
        self.assertTrue(blocks(self.tf, "resource", "azurerm_subnet_network_security_group_association"))
        self.assertTrue(blocks(self.tf, "resource", "azurerm_subnet_nat_gateway_association"))
        self.assertEqual(blocks(self.tf, "resource", "azurerm_network_security_rule"), {})

    def test_vm_uses_system_identity_and_premium_data_disk(self):
        vm = blocks(self.tf, "resource", "azurerm_linux_virtual_machine")["box"]
        self.assertRegex(vm, r'type\s*=\s*"SystemAssigned"')
        disk = blocks(self.tf, "resource", "azurerm_managed_disk")["data"]
        self.assertRegex(disk, r'storage_account_type\s*=\s*"Premium_LRS"')
        self.assertTrue(blocks(self.tf, "resource", "azurerm_virtual_machine_data_disk_attachment"))

    def test_roles_are_narrow(self):
        roles = blocks(self.tf, "resource", "azurerm_role_definition")
        self.assertEqual(set(roles), {"self_deallocate", "startstop"})

        def actions(body):
            m = re.search(r"actions\s*=\s*\[(.*?)\]", body, re.S)
            return set(re.findall(r'"([^"]+)"', m.group(1)))

        self.assertEqual(
            actions(roles["self_deallocate"]),
            {"Microsoft.Compute/virtualMachines/deallocate/action"},
        )
        self.assertEqual(
            actions(roles["startstop"]),
            {
                "Microsoft.Compute/virtualMachines/start/action",
                "Microsoft.Compute/virtualMachines/deallocate/action",
                "Microsoft.Compute/virtualMachines/read",
                # Power state lives only in the instance view.
                "Microsoft.Compute/virtualMachines/instanceView/read",
            },
        )
        for name, body in blocks(self.tf, "resource", "azurerm_role_assignment").items():
            self.assertRegex(body, r"scope\s*=\s*azurerm_linux_virtual_machine\.box\.id", name)
        self.assertNotIn('role_definition_name = "', self.tf)

    def test_tailscale_key_is_reusable_preauthorized_and_tagged(self):
        keys = blocks(self.tf, "resource", "tailscale_tailnet_key")
        self.assertEqual(len(keys), 1)
        body = next(iter(keys.values()))
        self.assertRegex(body, r"reusable\s*=\s*true")
        self.assertRegex(body, r"preauthorized\s*=\s*true")
        self.assertIn('"tag:devbox"', body)
        self.assertTrue(blocks(self.tf, "resource", "tailscale_acl"))

    def test_budget_alerts_by_email(self):
        budgets = blocks(self.tf, "resource", "azurerm_consumption_budget_resource_group")
        self.assertEqual(len(budgets), 1)
        body = next(iter(budgets.values()))
        self.assertIn('time_grain        = "Monthly"', body)
        self.assertIn("contact_emails = var.budget_alert_emails", body)

    def test_budget_start_date_is_not_a_fixed_default(self):
        # Azure rejects a start date in a past month, so a fixed default
        # would break the first apply once that month is over.
        var = blocks(self.tf, "variable")["budget_start_date"]
        self.assertRegex(var, r"default\s+=\s+null")
        body = next(iter(blocks(self.tf, "resource", "azurerm_consumption_budget_resource_group").values()))
        self.assertIn("start_date = local.budget_start_date", body)
        self.assertRegex(body, r"ignore_changes\s*=\s*\[time_period\]")
        self.assertIn('formatdate("YYYY-MM", timestamp())', self.tf)
        self.assertNotIn("budget_start_date   =", read(TF_DIR / "terraform.tfvars.example"))

    def test_shared_outputs_present(self):
        outputs = set(re.findall(r'^output\s+"([^"]+)"', read(TF_DIR / "outputs.tf"), re.M))
        self.assertTrue(SHARED_OUTPUTS <= outputs, SHARED_OUTPUTS - outputs)

    def test_secret_outputs_are_sensitive(self):
        outs = read(TF_DIR / "outputs.tf")
        for name in ["startstop_client_secret", "tailscale_auth_key"]:
            body = re.search(r'output\s+"%s"\s*\{(.*?)\n\}' % name, outs, re.S)
            self.assertIsNotNone(body, name)
            self.assertIn("sensitive   = true", body.group(1))

    def test_nothing_runs_apply(self):
        for path in TF_DIR.rglob("*"):
            if path.is_file() and path.suffix in {".tf", ".sh", ".yml", ".yaml", ".tftpl"}:
                self.assertNotIn("terraform apply -auto-approve", read(path), path)


class FirstBootTest(unittest.TestCase):
    def setUp(self):
        self.nix = read(TF_DIR / "templates" / "devbox-bootstrap.nix.tftpl")

    def test_first_switch_retries(self):
        self.assertIn('Restart = "on-failure";', self.nix)
        self.assertRegex(self.nix, r'RestartSec = "\d+s";')
        self.assertIn("StartLimitIntervalSec = 0;", self.nix)

    def test_box_deallocates_itself_if_switch_never_finishes(self):
        self.assertIn("systemd.timers.devbox-first-switch-deadline", self.nix)
        self.assertIn('OnBootSec = "${deadline_minutes}min";', self.nix)
        self.assertIn("/deallocate?api-version=", self.nix)
        self.assertIn("identity/oauth2/token", self.nix)
        vm = read(TF_DIR / "vm.tf")
        self.assertIn("deadline_minutes = var.first_switch_deadline_minutes", vm)

    def test_template_has_no_stray_interpolation(self):
        # Only the two template variables may use ${...}; shell and Nix
        # interpolation would be eaten by templatefile.
        self.assertEqual(
            set(re.findall(r"\$\{([^}]*)\}", self.nix)), {"nixos_flake", "deadline_minutes"}
        )

    def test_first_nixos_boot_has_hyperv_disk_drivers(self):
        # Azure disks need hv_vmbus/hv_storvsc in the initrd; nixos-infect's
        # hardware config has none, so stage 1 would never find root.
        self.assertIn("virtualisation.hypervGuest.enable = true;", self.nix)
        self.assertRegex(
            self.nix, r'boot\.initrd\.availableKernelModules = \[[^]]*"hv_vmbus"[^]]*"hv_storvsc"'
        )
        self.assertIn('fileSystems."/".device = lib.mkForce "/dev/disk/by-label/nixos";', self.nix)
        self.assertIn("{ config, lib, pkgs, ... }:", self.nix)

    def test_failed_infect_deallocates_the_box(self):
        ci = read(TF_DIR / "templates" / "cloud-init.yaml.tftpl")
        # Runs on every Ubuntu boot, not once per instance, so a box that
        # `devbox up` boots back into Ubuntu stops again.
        self.assertIn("path: /var/lib/cloud/scripts/per-boot/devbox-infect.sh", ci)
        self.assertNotIn("runcmd:", ci)
        self.assertIn("timeout ${deadline_minutes}m bash /root/nixos-infect", ci)
        self.assertIn('deallocate "nixos-infect failed', ci)
        self.assertIn('deallocate "could not download nixos-infect"', ci)
        self.assertIn('deallocate "an earlier nixos-infect run did not finish', ci)
        self.assertIn("identity/oauth2/token", ci)
        self.assertIn("/deallocate?api-version=", ci)
        # Label root only after nixos-infect succeeded, then reboot.
        self.assertIn("NO_REBOOT=1", ci)
        self.assertLess(ci.index("bash /root/nixos-infect"), ci.index("e2label"))
        self.assertLess(ci.index("e2label"), ci.rindex("reboot"))
        # Generation 2: the flake mounts the EFI system partition by label.
        label_esp = ci.index('fatlabel "$(findmnt -n -o SOURCE /boot/efi)" ESP')
        self.assertLess(ci.index("bash /root/nixos-infect"), label_esp)
        self.assertLess(label_esp, ci.rindex("reboot"))
        self.assertIn('deallocate "/boot is a separate partition', ci)
        self.assertEqual(
            set(re.findall(r"\$\{([^}]*)\}", ci)),
            {
                "indent(4, host_private_key)",
                "host_public_key",
                "indent(6, bootstrap_nix)",
                "nixos_infect_rev",
                "nixos_channel",
                "deadline_minutes",
            },
        )
        vm = read(TF_DIR / "vm.tf")
        cloud_init_call = vm[vm.index("cloud_init = templatefile") :]
        self.assertIn("deadline_minutes = var.first_switch_deadline_minutes", cloud_init_call)

    def test_readme_says_to_remove_old_tailscale_node_before_rebuild(self):
        readme = read(TF_DIR / "README.md")
        section = readme[readme.index("### Rebuilding the OS") :]
        self.assertLess(
            section.index("remove the old `h7-devbox` machine"),
            section.index("-replace=azurerm_linux_virtual_machine.box"),
        )

    def test_readme_applies_secrets_before_the_vm(self):
        readme = read(TF_DIR / "README.md")
        targeted = readme.index("terraform apply -target=tls_private_key.host -target=tailscale_tailnet_key.box")
        commit = readme.index("Commit both files on a branch and merge them")
        full = readme.index("### 9. Phase 2: the VM")
        self.assertLess(targeted, commit)
        self.assertLess(commit, full)
        self.assertIn("-replace=azurerm_linux_virtual_machine.box", readme)

    def test_readme_keeps_secrets_out_of_files(self):
        readme = read(TF_DIR / "README.md")
        guide = readme[readme.index("## First apply") : readme.index("## Outputs")]
        self.assertIn("$env:TF_VAR_tailscale_oauth_client_secret", guide)
        self.assertIn("sops encrypt --filename-override box.yaml", guide)
        self.assertIn("sops encrypt --filename-override client.yaml", guide)
        self.assertIn("devbox run --", guide)
        self.assertNotIn("\u2014", readme)


@unittest.skipUnless(terraform_bin(), "terraform not installed")
class TerraformTest(unittest.TestCase):
    def run_tf(self, cwd, *args):
        env = dict(os.environ, TF_IN_AUTOMATION="1", TF_INPUT="0")
        result = subprocess.run(
            [terraform_bin(), *args], cwd=cwd, env=env, capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_fmt(self):
        self.run_tf(TF_DIR, "fmt", "-check", "-recursive", "-diff")

    def test_validate_root(self):
        self.run_tf(TF_DIR, "init", "-backend=false", "-input=false")
        self.run_tf(TF_DIR, "validate")

    def test_validate_bootstrap(self):
        self.run_tf(BOOTSTRAP_DIR, "init", "-backend=false", "-input=false")
        self.run_tf(BOOTSTRAP_DIR, "validate")


if __name__ == "__main__":
    unittest.main()
