//! Enum tag metadata for the Verlet firmware SDK.
use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Error, Fields, Ident, Path, ext::IdentExt, parse_macro_input};

/// Lists a fieldless enum's integer tags and names for `verlet_firmware::variants!`.
#[proc_macro_derive(Variants, attributes(verlet))]
pub fn variants(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(input).unwrap_or_else(|e| e.into_compile_error().into())
}

fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    let name = input.ident;
    let Data::Enum(data) = input.data else {
        return Err(Error::new_spanned(name, "Variants requires an enum"));
    };
    let mut sdk: Path = syn::parse_quote!(::verlet_firmware);
    let mut repr = None;
    let mut policy = None;
    let mut non_exhaustive = false;
    for attr in &input.attrs {
        if attr.path().is_ident("repr") {
            let ty = attr.parse_args::<Ident>()?;
            if !matches!(
                ty.to_string().as_str(),
                "i8" | "i16" | "i32" | "u8" | "u16" | "u32"
            ) {
                return Err(Error::new_spanned(
                    ty,
                    "expected i8, i16, i32, u8, u16 or u32",
                ));
            }
            repr = Some(ty);
        } else if attr.path().is_ident("non_exhaustive") {
            non_exhaustive = true;
        } else if attr.path().is_ident("verlet") {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("crate") {
                    sdk = meta.value()?.parse()?;
                } else if meta.path.is_ident("open") || meta.path.is_ident("closed") {
                    if policy.replace(meta.path.is_ident("open")).is_some() {
                        return Err(meta.error("choose one of open or closed"));
                    }
                } else {
                    return Err(meta.error("expected open, closed or crate = path"));
                }
                Ok(())
            })?;
        }
    }
    let repr = repr.ok_or_else(|| {
        Error::new_spanned(
            &name,
            "Variants needs an explicit integer representation, such as #[repr(u8)]",
        )
    })?;
    let open = policy.unwrap_or(non_exhaustive);
    let mut rows = Vec::new();
    for variant in data.variants {
        if !matches!(variant.fields, Fields::Unit) {
            return Err(Error::new_spanned(
                variant.fields,
                "Variants needs unit variants. Publish a separate integer tag for payload enums",
            ));
        }
        let ident = variant.ident;
        let label = ident.unraw().to_string();
        // The compiler assigns implicit tags and evaluates all discriminant expressions.
        rows.push(quote!((Self::#ident as #repr as i64, #label)));
    }
    let (generics, ty, bounds) = input.generics.split_for_impl();
    Ok(quote! {
        impl #generics #sdk::Variants for #name #ty #bounds {
            type Repr = #repr;
            const OPEN: bool = #open;
            const TAGS: &'static [(i64, &'static str)] = &[#(#rows),*];
        }
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_layouts_payloads_and_conflicting_policies() {
        for (item, expected) in [
            ("enum Mode { Idle }", "explicit integer"),
            ("#[repr(u64)] enum Mode { Idle }", "expected i8"),
            ("#[repr(u8)] enum Mode { Run(u8) }", "unit variants"),
            (
                "#[repr(u8)] #[verlet(open, closed)] enum Mode { Idle }",
                "choose one",
            ),
        ] {
            let err = expand(syn::parse_str(item).unwrap()).unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
        }
    }
}
