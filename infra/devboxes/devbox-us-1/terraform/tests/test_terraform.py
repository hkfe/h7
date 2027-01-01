"""Checks for the devbox Terraform.

The real test is `terraform fmt -check -recursive` plus
`terraform init -backend=false && terraform validate`. Those run here when a
`terraform` binary is on PATH (or named by $TERRAFORM) and are skipped
otherwise. The static checks below always run and pin the safety rules from
the devbox plan: no inbound rules (the public IP is outbound only), narrow roles, the
exact outputs other tasks read, and no committed secrets or backend values.

Run: python -m unittest discover -s infra/devboxes/devbox-us-1/terraform/tests
"""

import os
import re
import shutil
import subprocess
import unittest
from pathlib import Path

TF_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = TF_DIR.parents[3]
SHARED = TF_DIR.parents[1] / "shared"
BOOTSTRAP_SCRIPT = SHARED / "bootstrap" / "bootstrap.ps1"
DEPLOY_WORKFLOW = REPO_ROOT / ".github" / "workflows" / "devbox-deploy.yml"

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
        self.assertTrue(BOOTSTRAP_SCRIPT.is_file(), BOOTSTRAP_SCRIPT)
        self.assertTrue(DEPLOY_WORKFLOW.is_file(), DEPLOY_WORKFLOW)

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
        self.assertIn("[string]$Location = 'eastus'", read(BOOTSTRAP_SCRIPT))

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

    def test_box_has_one_standard_public_ip_for_outbound_and_no_nat(self):
        nics = blocks(self.tf, "resource", "azurerm_network_interface")
        self.assertEqual(len(nics), 1)
        nic = next(iter(nics.values()))
        self.assertRegex(nic, r"public_ip_address_id\s*=\s*azurerm_public_ip\.box\.id")
        ips = blocks(self.tf, "resource", "azurerm_public_ip")
        self.assertEqual(list(ips), ["box"])
        # Standard SKU: closed to inbound unless an NSG rule allows it.
        self.assertRegex(ips["box"], r'sku\s*=\s*"Standard"')
        self.assertEqual(blocks(self.tf, "resource", "azurerm_nat_gateway"), {})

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
        self.assertEqual(blocks(self.tf, "resource", "azurerm_network_security_rule"), {})

    def test_vm_uses_system_identity_and_standard_ssd_data_disk(self):
        vm = blocks(self.tf, "resource", "azurerm_linux_virtual_machine")["box"]
        self.assertRegex(vm, r'type\s*=\s*"SystemAssigned"')
        disk = blocks(self.tf, "resource", "azurerm_managed_disk")["data"]
        # Standard SSD, changed in place (vm.tf). The OS disk stays Premium.
        self.assertRegex(disk, r'storage_account_type\s*=\s*"StandardSSD_LRS"')
        self.assertRegex(vm, r'storage_account_type\s*=\s*"Premium_LRS"')
        self.assertTrue(blocks(self.tf, "resource", "azurerm_virtual_machine_data_disk_attachment"))

    def test_data_disk_is_512_gb_and_grows_in_place(self):
        # 512 GB is an E20. The disk size comes from the variable, so raising
        # it is an in-place update; prevent_destroy refuses a replace.
        disk = blocks(self.tf, "resource", "azurerm_managed_disk")["data"]
        self.assertRegex(disk, r"disk_size_gb\s*=\s*var\.data_disk_size_gb")
        self.assertRegex(disk, r"prevent_destroy\s*=\s*true")
        size = blocks(self.tf, "variable")["data_disk_size_gb"]
        self.assertRegex(size, r"default\s*=\s*512\b")
        # No subscription-scope SKU read during the resize (see providers.tf).
        self.assertRegex(self.tf, r"managed_disk\s*\{\s*expand_without_downtime\s*=\s*false\s*\}")
        # NixOS grows the whole-disk ext4 file system after Azure grows the disk.
        storage = read(SHARED / "nixos" / "modules" / "storage.nix")
        self.assertRegex(storage, r"autoResize\s*=\s*true;")
        self.assertRegex(storage, r'default\s*=\s*"ext4";')

    def test_roles_are_narrow(self):
        roles = blocks(self.tf, "resource", "azurerm_role_definition")
        self.assertEqual(set(roles), {"self_deallocate", "startstop"})

        def actions(body):
            m = re.search(r"actions\s*=\s*\[(.*?)\]", body, re.S)
            return set(re.findall(r'"([^"]+)"', m.group(1)))

        self.assertEqual(
            actions(roles["self_deallocate"]),
            {
                "Microsoft.Compute/virtualMachines/deallocate/action",
                # The idle check reads the hold tag.
                "Microsoft.Resources/tags/read",
            },
        )
        self.assertEqual(
            actions(roles["startstop"]),
            {
                "Microsoft.Compute/virtualMachines/start/action",
                "Microsoft.Compute/virtualMachines/deallocate/action",
                "Microsoft.Compute/virtualMachines/read",
                # Power state lives only in the instance view.
                "Microsoft.Compute/virtualMachines/instanceView/read",
                # The hold tag (devbox hold); never virtualMachines/write.
                "Microsoft.Resources/tags/read",
                "Microsoft.Resources/tags/write",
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

    def ssh_rules(self):
        policy = read(TF_DIR / "tailscale.tf")
        body = policy[policy.index("    ssh = [") : policy.index("    tests =")]
        return re.findall(r"\{\s*(action[^{}]*?)\}", body)

    def test_only_the_owner_may_ssh_as_admin(self):
        rules = self.ssh_rules()
        self.assertEqual(len(rules), 2)
        users = {}
        for rule in rules:
            user = re.search(r'users\s*=\s*\["([^"]+)"\]', rule).group(1)
            users[user] = rule
        self.assertEqual(set(users), {"builder", "admin"})
        # Contributors (the secret's list) get builder only.
        self.assertRegex(users["builder"], r"src\s*=\s*var\.tailscale_users\b")
        self.assertNotIn("tailscale_admin_login", users["builder"])
        # admin: the one non-secret owner login, behind a Tailscale re-auth.
        self.assertRegex(users["admin"], r'action\s*=\s*"check"')
        self.assertRegex(users["admin"], r"src\s*=\s*\[var\.tailscale_admin_login\]")
        self.assertNotIn("tailscale_users", users["admin"])
        self.assertNotIn("root", read(TF_DIR / "tailscale.tf").split("    ssh = [")[1].split("    tests =")[0])

    def test_admin_login_is_a_public_default_not_a_secret(self):
        var = blocks(self.tf, "variable")["tailscale_admin_login"]
        self.assertRegex(var, r'default\s*=\s*"hkfe@github"')
        self.assertNotIn("sensitive", var)
        self.assertNotIn("TF_VAR_tailscale_admin_login", read(DEPLOY_WORKFLOW))

    def test_policy_tests_pin_admin_to_the_owner(self):
        # Tailscale refuses a policy whose sshTests fail, so these run on
        # every apply: the owner gets admin after a check, contributors are
        # denied admin and root.
        policy = read(TF_DIR / "tailscale.tf")
        tests = policy[policy.index("sshTests") :]
        self.assertRegex(tests, r'src\s*=\s*var\.tailscale_admin_login\s*dst\s*=\s*\["tag:devbox"\]\s*check\s*=\s*\["admin"\]')
        self.assertRegex(tests, r"for user in local\.tailscale_contributors")
        self.assertRegex(tests, r'deny\s*=\s*\["admin", "root"\]')
        self.assertRegex(policy, r"user if user != var\.tailscale_admin_login")

    def test_admin_has_passwordless_sudo_on_the_box(self):
        users = read(SHARED / "nixos" / "modules" / "users.nix")
        admin = users[users.index("users.users.admin") :]
        self.assertRegex(admin, r'extraGroups\s*=\s*\[\s*"wheel"\s*\]')
        self.assertRegex(users, r"security\.sudo\.wheelNeedsPassword\s*=\s*false;")
        builder = users[users.index("users.users.builder") : users.index("users.users.admin")]
        self.assertNotIn("wheel", builder)

    def test_budget_alerts_by_email(self):
        budgets = blocks(self.tf, "resource", "azurerm_consumption_budget_resource_group")
        self.assertEqual(len(budgets), 1)
        body = next(iter(budgets.values()))
        self.assertIn('time_grain        = "Monthly"', body)
        self.assertIn("contact_emails = var.budget_alert_emails", body)

    def test_an_apply_keeps_the_hold_tag(self):
        # `devbox hold` sets devbox-hold-until on the VM; the VM's tags come
        # from local.tags, so without this an apply would clear a hold.
        vm = blocks(self.tf, "resource", "azurerm_linux_virtual_machine")["box"]
        self.assertRegex(vm, r'ignore_changes\s*=\s*\[[^\]]*tags\["devbox-hold-until"\]')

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
        self.assertIn("{ config, lib, pkgs, ... }:", self.nix)

    def test_first_nixos_boot_loads_the_nvme_bus_driver(self):
        # On v6 sizes the NVMe controller is a Hyper-V virtual PCI device.
        # NixOS builds pci_hyperv as a module (Ubuntu builds it in), and
        # without it in the initrd stage 1 never sees the root disk. Both
        # the bootstrap config and the flake's must load it.
        modules = r'boot\.initrd\.kernelModules = \[[^]]*"pci_hyperv"[^]]*"nvme"'
        self.assertRegex(self.nix, modules)
        flake = read(TF_DIR.parent / "nixos" / "configuration.nix")
        self.assertRegex(flake, modules)

    def test_first_nixos_boot_mounts_root_by_label_as_ext4(self):
        # nixos-infect writes root as fsType "devtmpfs" on Azure's Ubuntu
        # (`df /dev/nvme0n1p1` sees /dev, as root is listed as /dev/root),
        # and stage 1 then mounts an empty devtmpfs. Force the whole entry.
        self.assertRegex(
            self.nix,
            r'fileSystems\."/" = lib\.mkForce \{\s*device = "/dev/disk/by-label/nixos";'
            r'\s*fsType = "ext4";\s*\};',
        )
        flake = read(TF_DIR.parent / "nixos" / "configuration.nix")
        self.assertRegex(
            flake,
            r'fileSystems\."/" = \{\s*device = "/dev/disk/by-label/nixos";\s*fsType = "ext4";',
        )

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
        # And only if the new system mounts root by that label as ext4.
        root_check = ci.index("/nix/var/nix/profiles/system/etc/fstab")
        self.assertLess(ci.index("bash /root/nixos-infect"), root_check)
        self.assertLess(root_check, ci.index("e2label"))
        self.assertIn('"/dev/disk/by-label/nixos ext4" ] ||', ci)
        self.assertIn('deallocate "the new system does not mount root', ci)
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
            section.index("replace=azurerm_linux_virtual_machine.box"),
        )

    def test_readme_applies_secrets_before_the_vm(self):
        readme = read(TF_DIR / "README.md")
        guide = readme[readme.index("## First apply") : readme.index("## Outputs")]
        bootstrap = guide.index("bootstrap.ps1")
        phase1 = guide.index("-f phase=1")
        merge = guide.index("### 4. Merge the box secrets")
        phase2 = guide.index("### 5. Phase 2: the VM")
        self.assertLess(bootstrap, phase1)
        self.assertLess(phase1, merge)
        self.assertLess(merge, phase2)
        self.assertIn("replace=azurerm_linux_virtual_machine.box", readme)

    def test_readme_keeps_secrets_out_of_files(self):
        readme = read(TF_DIR / "README.md")
        guide = readme[readme.index("## First apply") : readme.index("## Outputs")]
        # Only the emergency path handles the OAuth client locally, and only
        # in the shell.
        local = guide[guide.index("### Emergency only") :]
        self.assertIn("$env:TF_VAR_tailscale_oauth_client_secret", local)
        self.assertNotIn("TF_VAR_tailscale_oauth", guide[: guide.index("### Emergency only")])
        self.assertIn("devbox run --", guide)
        self.assertNotIn("\u2014", readme)


class DeployWorkflowTest(unittest.TestCase):
    """devbox-deploy.yml: the only place Terraform plans and applies."""

    def setUp(self):
        self.text = read(DEPLOY_WORKFLOW)
        self.plan = self.text[self.text.index("\n  plan:\n") : self.text.index("\n  apply:\n")]
        self.apply = self.text[self.text.index("\n  apply:\n") :]

    def test_actions_are_pinned_to_commits(self):
        uses = re.findall(r"uses:\s*(\S+)", self.text)
        self.assertTrue(uses)
        for ref in uses:
            self.assertRegex(ref, r"@[0-9a-f]{40}$", ref)

    def test_apply_is_a_devbox_us_1_deployment(self):
        self.assertRegex(self.apply, r"environment:\s*\n\s+name: devbox-us-1\n")
        self.assertIn("id-token: write", self.apply)
        self.assertRegex(self.apply, r"concurrency:\s*\n\s+group: devbox-us-1\n\s+cancel-in-progress: false")
        self.assertIn("github.ref == 'refs/heads/staging'", self.apply)

    def test_apply_applies_the_saved_plan(self):
        self.assertIn("-out=tfplan", self.apply)
        self.assertIn("terraform apply -no-color tfplan", self.apply)
        self.assertNotIn("-auto-approve", self.text)

    def test_plan_is_read_only_and_not_a_deployment(self):
        self.assertNotIn("environment:", self.plan)
        self.assertIn("-refresh=false -lock=false", self.plan)
        self.assertIn("vars.AZURE_PLAN_CLIENT_ID", self.plan)
        self.assertNotIn("secrets.TAILSCALE", self.plan)
        self.assertNotIn("terraform apply", self.plan)
        self.assertIn("github.event.pull_request.head.repo.full_name == github.repository", self.plan)

    def test_plan_placeholder_matches_tailscale_tf(self):
        # tailscale.tf leaves the policy unknown (no Tailscale API call) only
        # when it sees the plan job's placeholder OAuth client.
        placeholder = re.search(r"TF_VAR_tailscale_oauth_client_id: (\S+)", self.plan).group(1)
        tailscale = read(TF_DIR / "tailscale.tf")
        self.assertIn('var.tailscale_oauth_client_id == "%s"' % placeholder, tailscale)
        self.assertRegex(tailscale, r"acl\s*=\s*local\.tailscale_plan_only \? .*timestamp\(\).* : local\.tailscale_acl\n")
        self.assertNotIn("TF_VAR_tailscale_oauth_client_id: plan-has-no-tailscale-access", self.apply)

    def test_plan_keeps_the_startstop_owners_from_the_state(self):
        # Only the plan job passes the owners, and identity.tf only uses them
        # in the plan (placeholder Tailscale client), so an apply always makes
        # the identity that runs it the owner.
        self.assertIn("TF_VAR_plan_startstop_owners=", self.plan)
        self.assertNotIn("plan_startstop_owners", self.apply)
        identity = read(TF_DIR / "identity.tf")
        self.assertIn("local.tailscale_plan_only && length(var.plan_startstop_owners) > 0", identity)
        self.assertEqual(identity.count("owners       = local.startstop_owners") + identity.count("owners    = local.startstop_owners"), 2)

    def test_apply_keeps_console_edits_to_the_tailnet_policy(self):
        guard = self.apply[self.apply.index("name: Keep console edits to the tailnet policy") : self.apply.index("name: terraform apply")]
        self.assertIn('[ "$acl" = update ] && [ "$policy" = no-op ]', guard)
        self.assertIn("exit 1", guard)
        self.assertIn("overwrite_tailnet_policy:", self.text)
        self.assertLess(self.apply.index("name: Keep console edits"), self.apply.index("terraform apply -no-color tfplan"))

    def test_json_plans_only_go_through_jq(self):
        # terraform show -json prints sensitive values; keep them in a pipe.
        for line in self.text.splitlines():
            if "show -json" in line:
                self.assertIn("| jq ", line, line)

    def test_phase_one_is_targeted_and_the_vm_waits_for_box_secrets(self):
        self.assertIn("-target=tls_private_key.host -target=tailscale_tailnet_key.box", self.apply)
        guard = self.apply[self.apply.index("name: Check the phase") : self.apply.index("name: terraform plan")]
        self.assertIn("has azurerm_linux_virtual_machine.box", guard)
        self.assertIn('grep -qF "recipient: $recipient" ../secrets/box.yaml', guard)

    def test_secrets_are_never_printed_or_decrypted(self):
        self.assertNotIn("terraform output -json", self.text)
        self.assertNotIn("sops decrypt", self.text)
        self.assertNotIn("sops -d", self.text)
        # Sensitive outputs only ever go into a pipe to sops or a variable.
        for line in self.text.splitlines():
            if "tailscale_auth_key" in line and "output -raw" in line:
                self.assertTrue(line.rstrip().endswith("\\"), line)

    def test_downloads_are_checksummed(self):
        self.assertEqual(self.text.count("sha256sum -c -"), self.text.count("curl -fsSLo"))


class BootstrapScriptTest(unittest.TestCase):
    def setUp(self):
        self.text = read(BOOTSTRAP_SCRIPT)

    def test_federated_subjects(self):
        self.assertIn('"repo:${Repo}:environment:$Environment"', self.text)
        self.assertIn('"repo:${Repo}:pull_request"', self.text)
        self.assertIn("[string]$Environment = 'devbox-us-1'", self.text)

    def test_defaults(self):
        self.assertIn("'7e870fe3-3d59-4d2d-9e9d-9d23e72627b3'", self.text)
        self.assertIn("'e2b6c47f-d732-4765-9a4d-a67a8df613c9'", self.text)
        self.assertIn("[string]$Location = 'eastus'", self.text)

    def test_roles_stay_on_the_resource_group_and_state(self):
        self.assertNotRegex(self.text, r"--scope', \"/subscriptions/\$SubscriptionId\"")
        self.assertIn("Confirm-Role $deploy.SpId 'Contributor' $devboxScope", self.text)
        self.assertIn("Confirm-Role $plan.SpId 'Storage Blob Data Reader' $containerScope", self.text)
        self.assertIn("GuidNotEquals", self.text)

    def test_state_matches_the_backend(self):
        self.assertIn("[string]$StateResourceGroup = 'h7-devbox-tfstate'", self.text)
        self.assertIn("[string]$StateContainer = 'tfstate'", self.text)
        self.assertIn("[string]$StateKey = 'devbox.tfstate'", self.text)
        self.assertIn("'--allow-shared-key-access', 'false'", self.text)

    def test_secrets_go_through_stdin(self):
        self.assertIn("$Value | & gh @ghArgs", self.text)
        self.assertNotRegex(self.text, r"'(secret|variable)', 'set'[^\n]*--body")
        self.assertNotRegex(self.text, r"Write-(Host|Output|Done)[^\n]*\$ts\b")
        self.assertNotRegex(self.text, r"Write-(Host|Output|Done)[^\n]*\$plain\b")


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



if __name__ == "__main__":
    unittest.main()
