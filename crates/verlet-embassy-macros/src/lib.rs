//! The `#[task]` attribute of `verlet-embassy`. Use it as
//! `verlet_embassy::task`. That crate documents it.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as Tokens};
use quote::{ToTokens, format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Error, Expr, FnArg, Ident, ItemFn, LitStr, Pat, Path, Token};

/// Declares an Embassy task and names it for the profiler.
#[proc_macro_attribute]
pub fn task(args: TokenStream, item: TokenStream) -> TokenStream {
    let item = Tokens::from(item);
    match expand(args.into(), item.clone()) {
        Ok(tokens) => tokens.into(),
        // Keep the function, so one bad argument is the only error.
        Err(error) => {
            let error = error.to_compile_error();
            quote!(#error #item).into()
        }
    }
}

#[derive(Default)]
struct Args {
    name: Option<LitStr>,
    period_us: Option<Expr>,
    deadline_us: Option<Expr>,
    pool_size: Option<Expr>,
    embassy_executor: Option<Path>,
    verlet: Option<Path>,
}

struct Arg {
    key: Ident,
    value: Tokens,
}

impl Parse for Arg {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let key = input.call(Ident::parse_any)?;
        input.parse::<Token![=]>()?;
        let value: Expr = input.parse()?;
        Ok(Self {
            key,
            value: value.into_token_stream(),
        })
    }
}

impl Parse for Args {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut args = Self::default();
        for Arg { key, value } in Punctuated::<Arg, Token![,]>::parse_terminated(input)? {
            let seen = match key.to_string().as_str() {
                "name" => args.name.replace(syn::parse2(value)?).is_some(),
                "period_us" => args.period_us.replace(syn::parse2(value)?).is_some(),
                "deadline_us" => args.deadline_us.replace(syn::parse2(value)?).is_some(),
                "pool_size" => args.pool_size.replace(syn::parse2(value)?).is_some(),
                "embassy_executor" => args.embassy_executor.replace(path(value)?).is_some(),
                "verlet" => args.verlet.replace(path(value)?).is_some(),
                _ => {
                    return Err(Error::new(
                        key.span(),
                        "expected `name`, `period_us`, `deadline_us`, `pool_size`, \
                         `embassy_executor` or `verlet`",
                    ));
                }
            };
            if seen {
                return Err(Error::new(key.span(), format!("`{key}` is set twice")));
            }
        }
        Ok(args)
    }
}

/// A path, written bare or in a string as `embassy_executor::task` takes it.
fn path(value: Tokens) -> syn::Result<Path> {
    match syn::parse2::<LitStr>(value.clone()) {
        Ok(text) => text.parse(),
        Err(_) => syn::parse2(value),
    }
}

fn expand(args: Tokens, item: Tokens) -> syn::Result<Tokens> {
    let args: Args = syn::parse2(args)?;
    let function: ItemFn = syn::parse2(item)?;

    let renamed = args.embassy_executor.is_some();
    let embassy = args
        .embassy_executor
        .unwrap_or_else(|| syn::parse_quote!(::embassy_executor));
    let verlet = args
        .verlet
        .unwrap_or_else(|| syn::parse_quote!(::verlet_embassy));

    // Only the arguments that were written reach Embassy, so the default
    // expansion is the attribute a user would have typed.
    let mut embassy_args = Vec::new();
    if let Some(pool_size) = &args.pool_size {
        embassy_args.push(quote!(pool_size = #pool_size));
    }
    if renamed {
        embassy_args.push(quote!(embassy_executor = #embassy));
    }
    let attribute = if embassy_args.is_empty() {
        quote!(#[#embassy::task])
    } else {
        quote!(#[#embassy::task(#(#embassy_args),*)])
    };

    let ident = &function.sig.ident;
    let name = args
        .name
        .unwrap_or_else(|| LitStr::new(&ident.unraw().to_string(), ident.span()));
    let optional = |value: &Option<Expr>| match value {
        Some(value) => quote!(::core::option::Option::<u32>::Some(#value)),
        None => quote!(::core::option::Option::<u32>::None),
    };
    let period = optional(&args.period_us);
    let deadline = optional(&args.deadline_us);

    // Without the profiler nothing reads the label. This checks its types.
    let plain = quote! {
        const _: (&str, ::core::option::Option<u32>, ::core::option::Option<u32>) =
            (#name, #period, #deadline);

        #attribute
        #function
    };

    let traced = traced(
        &function, &attribute, &embassy, &verlet, &name, &period, &deadline,
    )?;

    Ok(quote! {
        #verlet::__task! {
            plain { #plain }
            traced { #traced }
        }
    })
}

/// The Embassy task under a hidden name, and a function with the user's
/// name that labels the spawn token.
fn traced(
    function: &ItemFn,
    attribute: &Tokens,
    embassy: &Path,
    verlet: &Path,
    name: &LitStr,
    period: &Tokens,
    deadline: &Tokens,
) -> syn::Result<Tokens> {
    let ident = &function.sig.ident;
    let inner_ident = format_ident!("__verlet_{}", ident.unraw());

    let mut inner = function.clone();
    inner.sig.ident = inner_ident.clone();
    inner.vis = syn::Visibility::Inherited;
    inner.attrs.retain(|attr| !attr.path().is_ident("doc"));

    let mut parameters = function.sig.inputs.clone();
    let mut forwarded = Vec::new();
    for parameter in &mut parameters {
        let FnArg::Typed(typed) = parameter else {
            return Err(Error::new_spanned(
                parameter,
                "task functions must not have `self` arguments",
            ));
        };
        let Pat::Ident(pattern) = typed.pat.as_mut() else {
            return Err(Error::new_spanned(
                &typed.pat,
                "pattern matching in task arguments is not yet supported",
            ));
        };
        pattern.mutability = None;
        let (attrs, ident) = (&typed.attrs, &pattern.ident);
        forwarded.push(quote!(#(#attrs)* #ident));
    }

    let attrs = &function.attrs;
    let visibility = &function.vis;
    let unsafety = &function.sig.unsafety;
    let mut call = quote!(#inner_ident(#(#forwarded),*));
    if unsafety.is_some() {
        // SAFETY: the caller of the outer function upholds the contract of
        // the task function, which is the same one.
        call = quote!(unsafe { #call });
    }
    let token = Ident::new("__verlet_token", Span::mixed_site());

    Ok(quote! {
        #[doc(hidden)]
        #attribute
        #inner

        #(#attrs)*
        #visibility #unsafety fn #ident(#parameters) -> ::core::result::Result<
            #embassy::SpawnToken<impl ::core::marker::Sized>,
            #embassy::SpawnError,
        > {
            static __VERLET_LABEL: #verlet::trace::Label = #verlet::trace::Label {
                name: #name,
                period_us: #period,
                deadline_us: #deadline,
            };
            let #token = #call?;
            // SAFETY: `profiler!` defines this symbol with this signature
            // as a safe function.
            unsafe extern "Rust" {
                safe fn _verlet_trace_label(task: u32, label: &'static #verlet::trace::Label);
            }
            _verlet_trace_label(#token.id(), &__VERLET_LABEL);
            ::core::result::Result::Ok(#token)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(tokens: Tokens) -> String {
        tokens.to_string().split_whitespace().collect()
    }

    fn expanded(args: Tokens, item: Tokens) -> String {
        text(expand(args, item).unwrap())
    }

    fn error(args: Tokens) -> String {
        expand(
            args,
            quote!(
                async fn control() {}
            ),
        )
        .unwrap_err()
        .to_string()
    }

    #[test]
    fn the_plain_branch_is_the_embassy_attribute_on_the_unchanged_function() {
        let item = quote! {
            /// Ticks.
            pub async fn control(mut sampler: Sampler<'static>) -> ! {
                loop {}
            }
        };
        let plain = text(quote! {
            #[::embassy_executor::task]
            #item
        });
        let out = expanded(quote!(), item);
        assert!(out.starts_with("::verlet_embassy::__task!{plain{"), "{out}");
        assert!(out.contains(&format!("{plain}}}traced{{")), "{out}");
        // The label defaults to the function name and declares nothing.
        assert!(out.contains(
            "(\"control\",::core::option::Option::<u32>::None,::core::option::Option::<u32>::None)"
        ));
    }

    #[test]
    fn the_pool_size_and_the_executor_path_reach_embassy() {
        let out = expanded(
            quote!(
                pool_size = 2,
                embassy_executor = "::exec",
                verlet = crate::v,
                name = "w"
            ),
            quote!(
                async fn worker(n: u32) {}
            ),
        );
        assert!(out.contains("#[::exec::task(pool_size=2,embassy_executor=::exec)]asyncfnworker"));
        assert!(out.starts_with("crate::v::__task!{"), "{out}");
        assert!(out.contains("::exec::SpawnToken<impl::core::marker::Sized>,::exec::SpawnError"));
    }

    #[test]
    fn the_traced_branch_labels_the_token_of_the_renamed_task() {
        let out = expanded(
            quote!(period_us = TICK_US, deadline_us = 500),
            quote!(
                pub(crate) async fn control(mut a: A, b: B) {}
            ),
        );
        let traced = out.split_once("traced{").unwrap().1;
        assert!(
            traced.contains("#[::embassy_executor::task]asyncfn__verlet_control(muta:A,b:B){}")
        );
        assert!(
            traced.contains("pub(crate)fncontrol(a:A,b:B)->"),
            "{traced}"
        );
        assert!(traced.contains("name:\"control\""));
        assert!(traced.contains("period_us:::core::option::Option::<u32>::Some(TICK_US)"));
        assert!(traced.contains("deadline_us:::core::option::Option::<u32>::Some(500)"));
        assert!(traced.contains("=__verlet_control(a,b)?;"), "{traced}");
        assert!(traced.contains("_verlet_trace_label(__verlet_token.id(),&__VERLET_LABEL);"));
    }

    #[test]
    fn an_unsafe_task_keeps_its_contract_on_the_outer_function() {
        let out = expanded(
            quote!(),
            quote!(
                async unsafe fn raw(p: P) {}
            ),
        );
        let traced = out.split_once("traced{").unwrap().1;
        assert!(traced.contains("unsafefnraw(p:P)->"), "{traced}");
        assert!(traced.contains("=unsafe{__verlet_raw(p)}?;"), "{traced}");
    }

    #[test]
    fn bad_arguments_are_named() {
        assert!(error(quote!(priority = 3)).starts_with("expected `name`"));
        assert_eq!(error(quote!(name = "a", name = "b")), "`name` is set twice");
        assert!(error(quote!(name = 3)).contains("string literal"));
        let pattern = expand(
            quote!(),
            quote!(
                async fn t((a, b): (A, B)) {}
            ),
        )
        .unwrap_err();
        assert!(pattern.to_string().starts_with("pattern matching"));
    }
}
