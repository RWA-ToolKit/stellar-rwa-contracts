"""Tests for scripts/check_authority_matrix.py (issue #843).

Run with: python3 -m unittest discover -s scripts/tests
"""
import contextlib
import io
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import check_authority_matrix as checker  # noqa: E402

# A contract using every construct the checker has to follow: helpers in the
# same impl, in a submodule and in a library crate, plus views and test code.
VAULT = r'''
#![no_std]
use soroban_sdk::{contract, contractimpl, Address, Env, Vec};
use common::admin::{accept as accept_handover};
mod guard;
use guard::require_admin;
#[cfg(test)]
mod test_not_written_yet;

#[contract]
pub struct Vault;

#[contractimpl]
impl Vault {
    /// Comments mentioning admin.require_auth() or `{` must not count.
    pub fn initialize(env: Env, admin: Address) {
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
    }
    pub fn set_limit(env: Env, admin: Address, limits: Vec<(Address, i128)>) {
        require_admin(&env, &admin);
        env.storage()
            .instance()
            .set(&DataKey::Limit, &limits);
    }
    pub fn sweep(env: Env, admin: Address) {
        Self::check(&env, &admin);
        TokenClient::new(&env, &token).transfer(&this, &admin, &1);
    }
    pub fn accept_admin(env: Env, new_admin: Address) {
        accept_handover(&env, &new_admin);
    }
    pub fn get_limit(env: Env, owner: Address) -> i128 {
        let open = "{ \" unbalanced (";
        let brace = '{';
        env.storage().instance().extend_ttl(1, 2);
        env.storage().instance().get(&DataKey::Limit).unwrap_or(0)
    }
    fn check(env: &Env, admin: &Address) {
        guard::require_admin(env, admin);
    }
}

#[cfg(test)]
mod tests {
    #[contractimpl]
    impl Mock {
        pub fn open_write(env: Env) { env.storage().instance().set(&1, &2); }
    }
}
'''

GUARD = """
pub(crate) fn require_admin(env: &Env, admin: &Address) {
    admin.require_auth();
}
"""

COMMON = """
pub mod admin;
"""

COMMON_ADMIN = """
pub fn accept<K>(env: &Env, new_admin: &Address) -> bool {
    new_admin.require_auth_for_args((1,).into_val(env));
    env.storage().instance().set(&1, new_admin);
    true
}
"""

ROWS = {
    "initialize": "Self",
    "set_limit": "Admin",
    "sweep": "Admin",
    "accept_admin": "Pending admin (self)",
}


def matrix(rows=None, extra=""):
    rows = ROWS if rows is None else rows
    table = "".join(f"| `{name}` | {role} | fails |\n" for name, role in rows.items())
    return (
        "# Authority Matrix\n\n"
        "## vault (`contracts/vault`)\n\n"
        "| Function | Required role | Failure |\n|---|---|---|\n" + table + extra
    )


class CheckerTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = tmp.name
        self.write("contracts/vault/src/lib.rs", VAULT)
        self.write("contracts/vault/src/guard.rs", GUARD)
        self.write("contracts/vault/Cargo.toml", '[package]\nname = "vault"\n')
        self.write("contracts/common/src/lib.rs", COMMON)
        self.write("contracts/common/src/admin.rs", COMMON_ADMIN)
        self.write("contracts/common/Cargo.toml", '[package]\nname = "common"\n')
        self.write("docs/AUTHORITY_MATRIX.md", matrix())

    def write(self, path, text):
        path = os.path.join(self.root, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)

    def add_to_vault(self, function):
        self.write(
            "contracts/vault/src/lib.rs",
            VAULT.replace("    fn check(", function + "\n    fn check(", 1),
        )

    def run_checker(self, *flags):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = checker.main(
                [os.path.join(self.root, "docs/AUTHORITY_MATRIX.md"), *flags]
            )
        return code, out.getvalue()

    def assert_passes(self, *flags):
        code, out = self.run_checker(*flags)
        self.assertEqual((code, out.count("\n")), (0, 1), out)

    def assert_fails(self, *expected, flags=()):
        """Exactly one problem per expected fragment."""
        code, out = self.run_checker(*flags)
        self.assertEqual(code, 1, out)
        for fragment in expected:
            self.assertIn(fragment, out)
        self.assertIn(f"\n{len(expected)} problem(s) found.", out, out)

    def test_consistent_contract_passes(self):
        self.assert_passes()
        self.assert_passes("--check-code")
        self.assert_passes("--check-format")

    def test_privileged_function_without_a_row(self):
        self.write(
            "docs/AUTHORITY_MATRIX.md",
            matrix({k: v for k, v in ROWS.items() if k != "sweep"}),
        )
        self.assert_fails("`sweep` requires authorization but has no row")

    def test_unauthenticated_write_is_reported_whatever_its_parameters(self):
        self.add_to_vault(
            "    pub fn reset(env: Env) { env.storage().persistent().remove(&1); }"
        )
        self.assert_fails("`reset` changes state but never calls require_auth")

    def test_documenting_a_role_does_not_excuse_missing_auth(self):
        self.add_to_vault(
            "    pub fn reset(env: Env) { env.storage().persistent().remove(&1); }"
        )
        self.write("docs/AUTHORITY_MATRIX.md", matrix({**ROWS, "reset": "Admin"}))
        self.assert_fails("`reset` changes state but never calls require_auth")

    def test_state_changes_are_seen_through_helpers_and_aliases(self):
        self.add_to_vault(
            """
    pub fn via_helper(env: Env) { Self::store(&env); }
    pub fn via_alias(env: Env) {
        let store = env.storage().persistent();
        store.set(&1, &2);
    }
    pub fn via_token(env: Env) { token::Client::new(&env, &t).transfer(&a, &b, &1); }
    pub fn via_upgrade(env: Env) { env.deployer().update_current_contract_wasm(h); }
    fn store(env: &Env) { env.storage().instance().set::<_, i128>(&1, &2); }
"""
        )
        self.assert_fails(
            "`via_helper` changes state",
            "`via_alias` changes state",
            "`via_token` changes state",
            "`via_upgrade` changes state",
        )

    def test_role_parameter_without_auth(self):
        self.add_to_vault("    pub fn peek(env: Env, admin: Address) -> bool { true }")
        self.assert_fails("`peek` takes `admin: Address` but never authorizes it")

    def test_commented_out_auth_does_not_count(self):
        self.add_to_vault(
            """    pub fn reset(env: Env, admin: Address) {
        // admin.require_auth();
        /* Self::check(&env, &admin); */
        env.storage().instance().remove(&1);
    }"""
        )
        self.assert_fails("`reset` changes state but never calls require_auth")

    def test_permissionless_must_be_explicit(self):
        self.add_to_vault("    pub fn poke(env: Env) { env.storage().instance().set(&1, &2); }")
        self.assert_fails("`poke` changes state")
        self.write(
            "docs/AUTHORITY_MATRIX.md",
            matrix({**ROWS, "poke": "Permissionless: refreshes a public counter"}),
        )
        self.assert_passes()

    def test_rows_claiming_no_auth_for_a_guarded_function(self):
        self.write(
            "docs/AUTHORITY_MATRIX.md",
            matrix({**ROWS, "initialize": "None (bootstrap)", "sweep": "Permissionless"}),
        )
        self.assert_fails(
            "`initialize` is documented as needing no authorization",
            "`sweep` is documented as needing no authorization",
        )

    def test_rows_claiming_auth_for_an_open_view(self):
        self.write("docs/AUTHORITY_MATRIX.md", matrix({**ROWS, "get_limit": "Admin"}))
        self.assert_fails("`get_limit` is documented as restricted to 'Admin'")

    def test_documented_function_that_no_longer_exists(self):
        self.write("docs/AUTHORITY_MATRIX.md", matrix({**ROWS, "snapshot": "Admin"}))
        self.assert_fails("`snapshot` is documented but vault exports no such function")

    def test_private_helpers_and_test_code_are_not_entry_points(self):
        self.write(
            "docs/AUTHORITY_MATRIX.md",
            matrix({**ROWS, "check": "Admin", "open_write": "Admin"}),
        )
        self.assert_fails("`check` is documented but", "`open_write` is documented but")

    def test_open_view_table_is_verified(self):
        section = (
            "\n### Explicitly open view functions (vault)\n\n"
            "| Function | Rationale |\n|---|---|\n| `{}` | Pure read. |\n"
        )
        self.write("docs/AUTHORITY_MATRIX.md", matrix(extra=section.format("get_limit")))
        self.assert_passes()
        self.write("docs/AUTHORITY_MATRIX.md", matrix(extra=section.format("sweep")))
        self.assert_fails("`sweep` is documented as an open view")

    def test_truncated_source(self):
        # Cut inside the impl, as happened to the dividend contract: the
        # entry point after the cut and the helper behind `sweep` are gone.
        cut = VAULT.index("    pub fn accept_admin")
        self.write("contracts/vault/src/lib.rs", VAULT[:cut])
        self.assert_fails(
            "the source looks truncated",
            "`sweep` changes state but never calls require_auth (the vault sources",
            "`accept_admin` is documented but vault exports no such function (the vault",
        )

    def test_unparseable_sources(self):
        for source, message in (
            (VAULT + "\n}\n", "unexpected '}'"),
            (VAULT + '\nconst A: &str = "open;\n', "string literal is never closed"),
            (VAULT + "\n/* open", "block comment is never closed"),
        ):
            with self.subTest(message):
                self.write("contracts/vault/src/lib.rs", source)
                self.assert_fails(message)

    def test_missing_module_file(self):
        self.write("contracts/vault/src/lib.rs", VAULT + "\nmod gone;\n")
        self.assert_fails("module `gone` has no source file")

    def test_entry_points_in_submodules_and_trait_impls(self):
        self.write(
            "contracts/vault/src/lib.rs", VAULT.replace("mod guard;", "mod guard;\nmod more;")
        )
        self.write(
            "contracts/vault/src/more.rs",
            """
#[contractimpl]
impl Vault { pub fn extra(env: Env) { env.storage().instance().set(&1, &2); } }
#[contractimpl(contracttrait)]
impl Hook for Vault { fn hook(env: Env) { env.storage().instance().set(&1, &2); } }
""",
        )
        self.assert_fails("more.rs:3: `extra` changes", "more.rs:5: `hook` changes")

    def test_contract_without_a_section_and_section_without_a_contract(self):
        self.write("docs/AUTHORITY_MATRIX.md", matrix().replace("## vault", "## safe"))
        code, out = self.run_checker("--check-code")
        self.assertEqual(code, 1)
        self.assertIn("no `## vault (...)` section", out)
        self.assertIn("section for `safe`, but contracts/safe is not a contract", out)

    def test_no_contracts_is_an_error(self):
        with tempfile.TemporaryDirectory() as empty:
            self.root = empty
            self.write("docs/AUTHORITY_MATRIX.md", "# Authority Matrix\n")
            self.assert_fails("no contracts found")

    def test_format_rules(self):
        good = "| `sweep` | Admin | fails |\n"
        for bad, message in (
            ("| `sweep` | Admin | fails\n", "row must start with"),
            ("| `sweep` | Admin |\n", "2 columns, header has 3"),
            ("| `sweep` |  Admin | fails |\n", "padded by exactly one space"),
            ("| sweep | Admin | fails |\n", "should name a function in backticks"),
            (good + good, "is already listed on line"),
        ):
            with self.subTest(message):
                self.write("docs/AUTHORITY_MATRIX.md", matrix().replace(good, bad))
                code, out = self.run_checker("--check-format")
                self.assertEqual(code, 1)
                self.assertIn(message, out)


if __name__ == "__main__":
    unittest.main()
