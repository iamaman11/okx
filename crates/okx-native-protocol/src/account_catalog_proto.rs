//! Canonical typed wire codec and read-only catalog projection.
//! Runtime uses one Protobuf snapshot; account finances and policy remain in SQL.
use crate::accounts::{AccountCatalog, AccountKey, Environment, VerifiedAccountConfig};
use prost::Message;
use std::{fs, io, path::Path};

pub const CATALOG_FILE: &str = "account-catalog.pb";
const VERSION: u32 = 1;
const MAX_BYTES: usize = 32 * 1024;
#[derive(Clone, PartialEq, Message)]
struct CatalogWire {
    #[prost(uint32, tag = "1")]
    version: u32,
    #[prost(string, tag = "2")]
    installation_id: String,
    #[prost(message, repeated, tag = "3")]
    accounts: Vec<AccountWire>,
}
#[derive(Clone, PartialEq, Message)]
struct AccountWire {
    #[prost(string, tag = "1")]
    venue: String,
    #[prost(uint32, tag = "2")]
    environment: u32,
    #[prost(string, tag = "3")]
    uid: String,
    #[prost(string, tag = "4")]
    alias: String,
    #[prost(string, tag = "5")]
    credential_ref: String,
    #[prost(string, tag = "6")]
    connect_operation_id: String,
    #[prost(string, tag = "7")]
    configuration_digest: String,
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "ACCOUNT_CATALOG_INVALID")
}
fn to_wire(a: &VerifiedAccountConfig) -> AccountWire {
    AccountWire {
        venue: a.account_key.venue.clone(),
        environment: match a.account_key.environment {
            Environment::Real => 1,
            Environment::Demo => 2,
        },
        uid: a.account_key.verified_uid.clone(),
        alias: a.alias.clone(),
        credential_ref: a.credential_ref.clone(),
        connect_operation_id: a.connect_operation_id.clone(),
        configuration_digest: a.configuration_digest.clone(),
    }
}
pub fn encode(c: &AccountCatalog) -> io::Result<Vec<u8>> {
    if !c.valid() {
        return Err(invalid());
    }
    let bytes = CatalogWire {
        version: VERSION,
        installation_id: c.installation_id.clone(),
        accounts: c.accounts.iter().map(to_wire).collect(),
    }
    .encode_to_vec();
    if bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    Ok(bytes)
}
pub fn decode(bytes: &[u8]) -> io::Result<AccountCatalog> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    let w = CatalogWire::decode(bytes).map_err(|_| invalid())?;
    if w.version != VERSION || w.encode_to_vec() != bytes {
        return Err(invalid());
    }
    let accounts = w
        .accounts
        .into_iter()
        .map(|a| {
            let environment = match a.environment {
                1 => Environment::Real,
                2 => Environment::Demo,
                _ => return Err(invalid()),
            };
            Ok(VerifiedAccountConfig {
                account_key: AccountKey {
                    venue: a.venue,
                    environment,
                    verified_uid: a.uid,
                },
                alias: a.alias,
                credential_ref: a.credential_ref,
                connect_operation_id: a.connect_operation_id,
                configuration_digest: a.configuration_digest,
            })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let c = AccountCatalog {
        schema: AccountCatalog::SCHEMA.into(),
        installation_id: w.installation_id,
        accounts,
    };
    if !c.valid() {
        return Err(invalid());
    }
    Ok(c)
}
pub fn load(root: &Path) -> io::Result<AccountCatalog> {
    decode(&fs::read(root.join(CATALOG_FILE))?)
}
