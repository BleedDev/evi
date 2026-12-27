//! Discord's program with Evi's library in it, signed anew for the user's own Mac ("ad hoc": by
//! nobody). Only the main program is: with library validation off it still loads the parts Discord
//! signed, and those keep their signatures, their rights and their place in the app's seal.

use apple_codesign::{CodeSignatureFlags, MachOSigner, SettingsScope, SigningSettings};
use plist::{Dictionary, Value};

use crate::macho::{self, Result, Signature};

/// What Evi needs under the hardened runtime: to be loaded at all, and to change code for its hooks
const NEEDED: [&str; 4] = [
    "com.apple.security.cs.disable-library-validation",
    "com.apple.security.cs.disable-executable-page-protection",
    "com.apple.security.cs.allow-unsigned-executable-memory",
    "com.apple.security.cs.allow-jit",
];

/// The rights an ad hoc signature can carry. macOS ends a program that claims one of the others
/// without its maker's profile: application-identifier, com.apple.developer.*, keychain-access-groups
fn allowed(name: &str) -> bool {
    name.starts_with("com.apple.security.") && name != "com.apple.security.application-groups"
}

pub fn entitlements(theirs: &Dictionary) -> Dictionary {
    let kept = theirs.iter().filter(|e| allowed(e.0)).map(|e| (e.0.clone(), e.1.clone()));
    kept.chain(NEEDED.map(|n| (n.to_owned(), Value::Boolean(true)))).collect()
}

/// What Discord's signature allows and this one can't, for the user
pub fn lost(theirs: &Dictionary) -> Vec<&str> {
    theirs.keys().map(String::as_str).filter(|n| !allowed(n)).collect()
}

pub struct Parts<'a> {
    /// Contents/Info.plist and Contents/_CodeSignature/CodeResources, as they are
    pub info: &'a [u8],
    pub resources: &'a [u8],
    /// The hardened runtime, as Discord has it. Without it macOS checks less, also for others
    pub hardened: bool,
}

/// The program with `library` in it. Read back and compared before it's given out
pub fn with_evi(program: &[u8], library: &str, parts: &Parts) -> Result<Vec<u8>> {
    let theirs = Signature::read(program)?;
    let ours = entitlements(&theirs.entitlements);
    let changed = macho::with_library(program, library)?;
    let done = signed(&changed, &theirs.id, None, &ours, parts)?;
    drop(changed);
    let is = Signature::read(&done)?;
    let flags = macho::ADHOC | if parts.hardened { macho::RUNTIME } else { 0 };
    let hash = |b: &[u8]| Some(<[u8; 32]>::from(<sha2::Sha256 as sha2::Digest>::digest(b)));
    let right = is.flags == flags && is.id == theirs.id && is.team.is_none() && is.der && is.entitlements == ours && is.info == hash(parts.info) && is.resources == hash(parts.resources);
    let same = macho::Head::read(&done)?.uuid == macho::Head::read(program)?.uuid;
    if !right || !same {
        return Err("the new signature isn't what it should be".into());
    }
    Ok(done)
}

pub(crate) fn signed(program: &[u8], id: &str, team: Option<&str>, entitlements: &Dictionary, parts: &Parts) -> Result<Vec<u8>> {
    let fail = |e: apple_codesign::AppleCodesignError| format!("signing it failed: {e}");
    let mut xml = Vec::new();
    Value::Dictionary(entitlements.clone()).to_writer_xml(&mut xml).map_err(|e| e.to_string())?;
    let mut s = SigningSettings::default();
    s.set_binary_identifier(SettingsScope::Main, id);
    if let Some(team) = team {
        s.set_team_id(team);
    }
    s.set_entitlements_xml(SettingsScope::Main, String::from_utf8_lossy(&xml)).map_err(fail)?;
    s.set_info_plist_data(SettingsScope::Main, parts.info.to_vec());
    s.set_code_resources_data(SettingsScope::Main, parts.resources.to_vec());
    if parts.hardened {
        s.set_code_signature_flags(SettingsScope::Main, CodeSignatureFlags::RUNTIME);
    }
    let mut out = Vec::with_capacity(program.len() + program.len() / 64);
    MachOSigner::new(program).map_err(fail)?.write_signed_binary(&s, &mut out).map_err(fail)?;
    Ok(out)
}
