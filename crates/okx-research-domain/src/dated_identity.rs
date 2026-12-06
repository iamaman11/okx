//! Preserve venue identity separately from the settlement currency.
//! Syntax alone cannot attest the reference's economics or funding rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatedIdentity<'a> {
    pub instrument: &'a str,
    pub family: &'a str,
    pub base_asset: &'a str,
    pub quote_currency: &'a str,
    pub expiry_suffix: &'a str,
}

impl<'a> DatedIdentity<'a> {
    pub fn parse(instrument: &'a str) -> Option<Self> {
        let (family, expiry_suffix) = instrument.rsplit_once('-')?;
        let (base_asset, family_quote) = family.split_once('-')?;
        let token = |value: &str| {
            !value.is_empty()
                && value
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        };
        let quote_currency = match family_quote {
            "USD_UM" => "USD",
            value if token(value) => value,
            _ => return None,
        };
        if instrument.len() > 64
            || !token(base_asset)
            || base_asset == quote_currency
            || expiry_suffix.len() != 6
            || !expiry_suffix.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        Some(Self {
            instrument,
            family,
            base_asset,
            quote_currency,
            expiry_suffix,
        })
    }

    pub fn matches_reference(&self, family: &str, underlying: &str, rule_type: &str) -> bool {
        family == self.family
            && underlying == format!("{}-{}", self.base_asset, self.quote_currency)
            && rule_type == "normal"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn venue_family_is_not_the_settlement_currency() {
        let id = DatedIdentity::parse("BTC-USD_UM-261225").unwrap();
        assert_eq!(id.family, "BTC-USD_UM");
        assert_eq!(id.base_asset, "BTC");
        assert_eq!(id.quote_currency, "USD");
        assert_eq!(id.expiry_suffix, "261225");
        assert!(id.matches_reference("BTC-USD_UM", "BTC-USD", "normal"));
        assert!(!id.matches_reference("BTC-USD", "BTC-USD", "normal"));
        assert!(!id.matches_reference("BTC-USD_UM", "BTC-USDT", "normal"));
        assert!(!id.matches_reference("BTC-USD_UM", "BTC-USD", "xperp"));
        assert_eq!(
            DatedIdentity::parse("BTC-USDT-270326")
                .unwrap()
                .quote_currency,
            "USDT"
        );
        for invalid in [
            "BTC-USD_UM_XPERP-310404",
            "BTC-USDT_UM-270326",
            "BTC-USD_OTHER-270326",
            "BTC-USD_UM-SWAP",
            "BTC-BTC-270326",
            "BTC-USD_UM-270326-C",
            "../BTC-USD_UM-270326",
        ] {
            assert!(DatedIdentity::parse(invalid).is_none());
        }
    }
}
