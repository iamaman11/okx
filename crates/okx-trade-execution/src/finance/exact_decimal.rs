//! Exact signed decimal operations; products choose their own error context.
use num_bigint::BigInt;
use rust_decimal::Decimal;

// Decimal checked operations may round at the representable boundary.
// Compare with exact scaled integer arithmetic before accepting the result.
pub(super) fn units(value: Decimal) -> BigInt {
    BigInt::from(value.mantissa()) * BigInt::from(10_u8).pow(28 - value.scale())
}

pub(super) fn add(a: Decimal, b: Decimal) -> Option<Decimal> {
    a.checked_add(b)
        .filter(|result| units(*result) == units(a) + units(b))
}

pub(super) fn sub(a: Decimal, b: Decimal) -> Option<Decimal> {
    a.checked_sub(b)
        .filter(|result| units(*result) == units(a) - units(b))
}

pub(super) fn mul(a: Decimal, b: Decimal) -> Option<Decimal> {
    a.checked_mul(b)
        .filter(|result| units(*result) * BigInt::from(10_u8).pow(28) == units(a) * units(b))
}
