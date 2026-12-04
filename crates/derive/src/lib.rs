//! `#[derive(FromRow)]`: builds a struct from a database row by matching each field name
//! to a column name, like sqlx's derive of the same name. Serde attributes are ignored,
//! so a field skipped in JSON output is still read from the database.

use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, parse_macro_input};

#[proc_macro_derive(FromRow)]
pub fn derive_from_row(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let Data::Struct(data) = &input.data else {
        return syn::Error::new_spanned(name, "FromRow works on structs with named fields").to_compile_error().into();
    };
    let Fields::Named(fields) = &data.fields else {
        return syn::Error::new_spanned(name, "FromRow works on structs with named fields").to_compile_error().into();
    };
    let assigns = fields.named.iter().map(|f| {
        let ident = f.ident.as_ref().expect("named field");
        let column = ident.to_string();
        quote! { #ident: row.get(#column)? }
    });
    quote! {
        impl #impl_generics ::quotient_core::db::FromRow for #name #ty_generics #where_clause {
            fn from_row(row: &::quotient_core::db::Row) -> ::std::result::Result<Self, ::quotient_core::db::DbError> {
                Ok(Self { #(#assigns),* })
            }
        }
    }
    .into()
}
