// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Provides the attribute `#[command]`, which makes a function one that the app can call.
//!
//! The app sends the name of a command and its arguments as one JSON object. Somebody has to take
//! each argument out of that object and turn the result back into JSON. This attribute writes that
//! code from the function's own signature, so the two can't differ.
//!
//! How it works:
//! 1. The function stays as it is.
//! 2. Beside it comes a type with the same name that implements `Command` (`crates/host/src/call.rs`).
//!    Its `call` reads the arguments, runs the function, and gives its result back as an answer.
//! 3. An argument of the type `Shared<'_>` or `Handle` is not read from the JSON: the host has it.
//! 4. An `async fn` runs on the threads for work, any other function on the main thread.
//! 5. The name of an argument in JSON is that of the parameter in camel case, as in JavaScript:
//!    `new_name` is `newName`. An argument that is missing counts as null.
//!
//! Where it fits:
//! - Used for every command in `crates/host`. The list of those that the app may call is in
//!   `crates/host/src/engine/mod.rs`.

use proc_macro::TokenStream;
use quote::quote;
use syn::{parse_macro_input, FnArg, ItemFn, Pat, ReturnType, Type};

/// Makes the function below it a command. See the description of this crate.
#[proc_macro_attribute]
pub fn command(_: TokenStream, item: TokenStream) -> TokenStream {
    let f = parse_macro_input!(item as ItemFn);
    match wrapper(&f) {
        Ok(beside) => quote!(#f #beside).into(),
        Err(e) => {
            let e = e.to_compile_error();
            quote!(#f #e).into()
        }
    }
}

/// Returns the type that stands beside the function `f`, with its `Command`.
fn wrapper(f: &ItemFn) -> syn::Result<proc_macro2::TokenStream> {
    let (name, vis) = (&f.sig.ident, &f.vis);
    let mut reads = Vec::new();
    let mut gives = Vec::new();
    for arg in &f.sig.inputs {
        let FnArg::Typed(arg) = arg else {
            return Err(syn::Error::new_spanned(arg, "a command has no self"));
        };
        let Pat::Ident(pat) = &*arg.pat else {
            return Err(syn::Error::new_spanned(
                &arg.pat,
                "a command's argument has a name",
            ));
        };
        let (id, ty) = (&pat.ident, &arg.ty);
        match last_name(ty).as_deref() {
            Some("Shared") => gives.push(quote!(host.state())),
            Some("Handle") => gives.push(quote!(host.clone())),
            _ => {
                let json = camel(&id.to_string());
                reads.push(quote!(let #id: #ty = crate::call::arg(&mut given, #json)?;));
                gives.push(quote!(#id));
            }
        }
    }
    // Whether it may be refused, and whether it answers in bytes, is read from the type it returns.
    let kind = match &f.sig.output {
        ReturnType::Type(_, ty) if matches!(last_name(ty).as_deref(), Some("Res" | "Result")) => {
            let ok = quote!(#ty).to_string();
            if ok.contains("Bytes") {
                quote!(bytes)
            } else {
                quote!(result)
            }
        }
        _ => quote!(plain),
    };
    // An `async fn` waits on the threads for work. Any other command runs on the main thread.
    let run = if f.sig.asyncness.is_some() {
        quote!(crate::call::#kind(#name(#(#gives),*).await))
    } else {
        quote!(crate::call::on_main(host, move || crate::call::#kind(#name(#(#gives),*))).await)
    };
    let text = name.to_string();
    Ok(quote! {
        #[doc(hidden)]
        #[allow(non_camel_case_types)]
        #vis struct #name {}
        #[allow(unused_variables, unused_mut, clippy::unit_arg)]
        impl crate::call::Command for #name {
            const NAME: &'static str = #text;
            fn call(host: crate::shell::Handle, mut given: crate::call::Args) -> crate::call::Answering {
                Box::pin(async move {
                    #(#reads)*
                    #run
                })
            }
        }
    })
}

/// Returns the last part of a type's name: `Shared` for `crate::shell::Shared<'_>`.
fn last_name(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    p.path.segments.last().map(|s| s.ident.to_string())
}

/// Returns a name from Rust as JavaScript writes it: `new_name` becomes `newName`.
fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut up = false;
    for c in name.chars() {
        if c == '_' {
            up = true;
        } else if std::mem::take(&mut up) {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_argument_has_the_name_that_javascript_gives_it() {
        assert_eq!(super::camel("id"), "id");
        assert_eq!(super::camel("terms_sha256"), "termsSha256");
        assert_eq!(super::camel("touch_id_after_lock"), "touchIdAfterLock");
    }
}
