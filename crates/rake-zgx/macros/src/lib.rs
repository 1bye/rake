//! Procedural macro lowering Rake view markup to zgx compose views.

use proc_macro::TokenStream;
use proc_macro_crate::{FoundCrate, crate_name};
use quote::{format_ident, quote};
use syn::parse_macro_input;

mod lower;

/// Builds a retained zgx compose view from Rake's HTML-like markup.
///
/// This backend-specific macro intentionally differs from `rake::view!` where
/// GPUI concepts do not exist in zgx. See `docs/backends/zgx.md`.
#[proc_macro]
pub fn view(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as rake_view_syntax::View);
    let expanded = facade().and_then(|rake| lower::expand(&input, &rake));

    expanded
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

fn facade() -> syn::Result<proc_macro2::TokenStream> {
    match crate_name("rake-zgx") {
        Ok(FoundCrate::Itself) => Ok(quote!(crate)),
        Ok(FoundCrate::Name(name)) => {
            let name = format_ident!("{name}");
            Ok(quote!(::#name))
        }
        Err(error) => Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!("a rake-zgx dependency is required: {error}"),
        )),
    }
}
