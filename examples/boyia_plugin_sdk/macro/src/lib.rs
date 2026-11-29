//! `#[boyia_class]` — compile-time class registrar with unrolled `attach_method` calls.
//! Child fns use `#[boyia_async_builtin]` or `#[boyia_sync_builtin]` (parsed by this macro).
//! `#[boyia_native_object]` stores instance state in `nativePtr` + `Box`.

use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::{format_ident, quote};
use syn::{
    parse::Parse, parse_macro_input, token::Comma, Attribute, Expr, ExprLit, Field, Fields, FnArg,
    ImplItem, ImplItemFn, ItemFn, ItemImpl, ItemStruct, Lit, LitStr, Meta, Pat, PatType, Type,
    TypePath,
};

struct ClassConfig {
    name: LitStr,
    registrar: syn::Ident,
}

impl Parse for ClassConfig {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let mut name = None;
        let mut registrar = None;

        while !input.is_empty() {
            let key: syn::Ident = input.parse()?;
            if key == "native" {
                return Err(syn::Error::new(
                    key.span(),
                    "`native` on `#[boyia_class]` is removed; use `#[boyia_native_object]` on the struct when methods take `self`",
                ));
            }
            input.parse::<syn::Token![=]>()?;
            match key.to_string().as_str() {
                "name" => name = Some(parse_string_lit(input)?),
                "registrar" => registrar = Some(input.parse()?),
                other => {
                    return Err(syn::Error::new(
                        key.span(),
                        format!("unknown key `{other}`, expected `name` or `registrar`"),
                    ));
                }
            }
            if input.peek(Comma) {
                input.parse::<Comma>()?;
            }
        }

        Ok(ClassConfig {
            name: name.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "missing `name = \"...\"` in attribute")
            })?,
            registrar: registrar.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "missing `registrar = ...` in attribute")
            })?,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelfArg {
    None,
    Ref,
    Mut,
}

struct AsyncMethodConfig {
    native: Option<syn::Ident>,
    method: LitStr,
    before: Option<syn::Path>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SyncCallbackMode {
    None,
    /// Callback is stored on the native object and emitted later (`persistent_callbacks`).
    Persistent,
    /// Callback is injected into the work fn, which owns invoking/releasing it.
    Owned,
}

struct SyncMethodConfig {
    native: Option<syn::Ident>,
    method: LitStr,
    callback: SyncCallbackMode,
    varargs: bool,
}

#[derive(Default)]
struct NativeObjectConfig {
    persistent_callbacks: Vec<LitStr>,
}

enum BuiltinKind {
    Async(AsyncMethodConfig),
    Sync(SyncMethodConfig),
}

fn parse_string_lit(input: syn::parse::ParseStream) -> syn::Result<LitStr> {
    let expr: Expr = input.parse()?;
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(lit), ..
        }) => Ok(lit),
        other => Err(syn::Error::new_spanned(
            other,
            "expected a string literal",
        )),
    }
}

fn expr_to_path(expr: Expr) -> syn::Result<syn::Path> {
    match expr {
        Expr::Path(p) => Ok(p.path),
        other => Err(syn::Error::new_spanned(
            other,
            "expected a function path for `before`",
        )),
    }
}

fn parse_async_config(meta: &Meta) -> syn::Result<AsyncMethodConfig> {
    let Meta::List(list) = meta else {
        return Err(syn::Error::new_spanned(
            meta,
            "expected `#[boyia_async_builtin(method = \"...\")]`",
        ));
    };
    syn::parse2(list.tokens.clone())
}

impl Parse for AsyncMethodConfig {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let mut native = None;
        let mut method = None;
        let mut before = None;

        while !input.is_empty() {
            let key: syn::Ident = input.parse()?;
            input.parse::<syn::Token![=]>()?;
            match key.to_string().as_str() {
                "native" => native = Some(input.parse()?),
                "method" => method = Some(parse_string_lit(input)?),
                "before" => {
                    let expr: Expr = input.parse()?;
                    before = Some(expr_to_path(expr)?);
                }
                "class" => {
                    return Err(syn::Error::new(
                        key.span(),
                        "`class` belongs on `#[boyia_class]`, not on `#[boyia_async_builtin]`",
                    ));
                }
                other => {
                    return Err(syn::Error::new(
                        key.span(),
                        format!(
                            "unknown key `{other}`, expected `method`, `native`, or `before`"
                        ),
                    ));
                }
            }
            if input.peek(Comma) {
                input.parse::<Comma>()?;
            }
        }

        Ok(AsyncMethodConfig {
            native,
            method: method.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "missing `method = \"...\"` in attribute")
            })?,
            before,
        })
    }
}

fn parse_sync_config(meta: &Meta) -> syn::Result<SyncMethodConfig> {
    let Meta::List(list) = meta else {
        return Err(syn::Error::new_spanned(
            meta,
            "expected `#[boyia_sync_builtin(method = \"...\")]`",
        ));
    };
    syn::parse2(list.tokens.clone())
}

impl Parse for SyncMethodConfig {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let mut native = None;
        let mut method = None;
        let mut callback = SyncCallbackMode::None;
        let mut varargs = false;

        while !input.is_empty() {
            let key: syn::Ident = input.parse()?;
            if input.peek(syn::Token![=]) {
                input.parse::<syn::Token![=]>()?;
                match key.to_string().as_str() {
                    "native" => native = Some(input.parse()?),
                    "method" => method = Some(parse_string_lit(input)?),
                    "callback" => {
                        let mode = parse_string_lit(input)?;
                        match mode.value().as_str() {
                            "persistent" => callback = SyncCallbackMode::Persistent,
                            "owned" => callback = SyncCallbackMode::Owned,
                            other => {
                                return Err(syn::Error::new_spanned(
                                    mode,
                                    format!(
                                        "unsupported callback mode `{other}`; expected `persistent` or `owned`"
                                    ),
                                ));
                            }
                        }
                    }
                    "before" => {
                        return Err(syn::Error::new(
                            key.span(),
                            "`before` is only supported on `#[boyia_async_builtin]`",
                        ));
                    }
                    "class" => {
                        return Err(syn::Error::new(
                            key.span(),
                            "`class` belongs on `#[boyia_class]`, not on `#[boyia_sync_builtin]`",
                        ));
                    }
                    "varargs" => {
                        return Err(syn::Error::new(
                            key.span(),
                            "`varargs` is a bare flag; write `varargs` without `= ...`",
                        ));
                    }
                    other => {
                        return Err(syn::Error::new(
                            key.span(),
                            format!(
                                "unknown key `{other}`, expected `method`, `native`, `callback`, or `varargs`"
                            ),
                        ));
                    }
                }
            } else {
                match key.to_string().as_str() {
                    "varargs" => varargs = true,
                    other => {
                        return Err(syn::Error::new(
                            key.span(),
                            format!("unknown flag `{other}`; the only bare flag is `varargs`"),
                        ));
                    }
                }
            }
            if input.peek(Comma) {
                input.parse::<Comma>()?;
            }
        }

        Ok(SyncMethodConfig {
            native,
            method: method.ok_or_else(|| {
                syn::Error::new(Span::call_site(), "missing `method = \"...\"` in attribute")
            })?,
            callback,
            varargs,
        })
    }
}

impl Parse for NativeObjectConfig {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let mut cfg = NativeObjectConfig::default();
        while !input.is_empty() {
            let key: syn::Ident = input.parse()?;
            input.parse::<syn::Token![=]>()?;
            match key.to_string().as_str() {
                "persistent_callbacks" => {
                    let arr: syn::ExprArray = input.parse()?;
                    let mut names = Vec::new();
                    for elem in arr.elems {
                        let Expr::Lit(ExprLit { lit: Lit::Str(s), .. }) = elem else {
                            return Err(syn::Error::new_spanned(
                                elem,
                                "persistent_callbacks expects string literals",
                            ));
                        };
                        names.push(s);
                    }
                    cfg.persistent_callbacks = names;
                }
                other => {
                    return Err(syn::Error::new(
                        key.span(),
                        format!("unknown key `{other}` on #[boyia_native_object]"),
                    ));
                }
            }
            if input.peek(Comma) {
                input.parse::<Comma>()?;
            }
        }
        Ok(cfg)
    }
}

fn take_attr_config(attrs: &mut Vec<Attribute>) -> syn::Result<Option<BuiltinKind>> {
    if let Some(idx) = attrs
        .iter()
        .position(|a| a.path().is_ident("boyia_async_builtin"))
    {
        let attr = attrs.remove(idx);
        return Ok(Some(BuiltinKind::Async(parse_async_config(&attr.meta)?)));
    }
    if let Some(idx) = attrs
        .iter()
        .position(|a| a.path().is_ident("boyia_sync_builtin"))
    {
        let attr = attrs.remove(idx);
        return Ok(Some(BuiltinKind::Sync(parse_sync_config(&attr.meta)?)));
    }
    Ok(None)
}

struct ArgInfo {
    name: syn::Ident,
    ty: Type,
    optional_default: Option<String>,
    /// 1-based script argument index.
    index: usize,
    consumes_script_arg: bool,
}

fn pat_ident(pat: &Pat) -> syn::Result<syn::Ident> {
    match pat {
        Pat::Ident(pi) => Ok(pi.ident.clone()),
        other => Err(syn::Error::new_spanned(
            other,
            "only simple identifier parameters are supported",
        )),
    }
}

fn parse_optional_default(attrs: &[syn::Attribute]) -> Option<String> {
    for attr in attrs {
        if !attr.path().is_ident("optional") {
            continue;
        }
        let mut default = None;
        if attr
            .parse_nested_meta(|meta| {
                if meta.path.is_ident("default") {
                    let value: LitStr = meta.value()?.parse()?;
                    default = Some(value.value());
                }
                Ok(())
            })
            .is_ok()
        {
            return default;
        }
    }
    None
}

fn collect_args(func: &ItemFn, varargs: bool) -> syn::Result<(SelfArg, Vec<ArgInfo>)> {
    let mut self_arg = SelfArg::None;
    let mut args = Vec::new();
    let mut index = 1usize;
    for input in &func.sig.inputs {
        if let FnArg::Receiver(recv) = input {
            self_arg = if recv.mutability.is_some() {
                SelfArg::Mut
            } else {
                SelfArg::Ref
            };
            continue;
        }
        let FnArg::Typed(PatType { attrs, pat, ty, .. }) = input else {
            continue;
        };
        let name = pat_ident(pat)?;
        let optional_default = parse_optional_default(attrs);
        let consumes_script_arg = !is_async_ctx_type(ty) && !is_script_callback_type(ty);
        args.push(ArgInfo {
            name,
            ty: (**ty).clone(),
            optional_default,
            index,
            consumes_script_arg,
        });
        if consumes_script_arg {
            index += 1;
        }
    }
    if varargs {
        let Some(last) = args.last_mut() else {
            return Err(syn::Error::new_spanned(
                &func.sig,
                "`varargs` requires a `Vec<BoyiaScalar>` or `Vec<String>` parameter as the last argument",
            ));
        };
        if is_script_callback_type(&last.ty) {
            return Err(syn::Error::new_spanned(
                &last.ty,
                "`varargs` cannot be combined with `callback = \"owned\"`; the last parameter must be `Vec<BoyiaScalar>` or `Vec<String>`",
            ));
        }
        if !is_vec_boyia_scalar(&last.ty) && !is_vec_string(&last.ty) {
            return Err(syn::Error::new_spanned(
                &last.ty,
                "`varargs` requires the last parameter to be `Vec<BoyiaScalar>` or `Vec<String>`",
            ));
        }
        // The sink absorbs trailing script args; it does not occupy a fixed slot.
        last.consumes_script_arg = false;
    }
    Ok((self_arg, args))
}

fn is_async_ctx_type(ty: &Type) -> bool {
    type_last_ident(ty).as_deref() == Some("BuiltinCtx")
}

fn is_script_callback_type(ty: &Type) -> bool {
    type_last_ident(ty).as_deref() == Some("ScriptCallback")
}

fn type_last_ident(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(TypePath { path, .. }) => path.segments.last().map(|s| s.ident.to_string()),
        Type::Tuple(t) if t.elems.is_empty() => Some("()".into()),
        _ => None,
    }
}

fn method_suffix_ident(method: &str) -> syn::Ident {
    let mut out = String::new();
    for ch in method.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    format_ident!("{}", out)
}

fn is_option_string(ty: &Type) -> bool {
    let Type::Path(TypePath { path, .. }) = ty else {
        return false;
    };
    let Some(seg) = path.segments.last() else {
        return false;
    };
    if seg.ident != "Option" {
        return false;
    }
    let syn::PathArguments::AngleBracketed(args) = &seg.arguments else {
        return false;
    };
    args.args.len() == 1
        && args
            .args
            .iter()
            .next()
            .and_then(|a| match a {
                syn::GenericArgument::Type(inner) => type_last_ident(inner),
                _ => None,
            })
            .as_deref()
            == Some("String")
}

fn strip_optional_from_func(func: &mut ItemFn) {
    for input in &mut func.sig.inputs {
        if let FnArg::Typed(pt) = input {
            pt.attrs.retain(|a| !a.path().is_ident("optional"));
        }
    }
}

fn is_option_json_value(ty: &Type) -> bool {
    let Type::Path(TypePath { path, .. }) = ty else {
        return false;
    };
    let Some(seg) = path.segments.last() else {
        return false;
    };
    if seg.ident != "Option" {
        return false;
    }
    let syn::PathArguments::AngleBracketed(args) = &seg.arguments else {
        return false;
    };
    args.args.len() == 1
        && args
            .args
            .iter()
            .next()
            .and_then(|a| match a {
                syn::GenericArgument::Type(inner) => Some(is_json_value_type(inner)),
                _ => None,
            })
            == Some(true)
}

fn vec_element_type<'a>(ty: &'a Type) -> Option<&'a Type> {
    let Type::Path(TypePath { path, .. }) = ty else {
        return None;
    };
    let seg = path.segments.last()?;
    if seg.ident != "Vec" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    match args.args.first()? {
        syn::GenericArgument::Type(inner) => Some(inner),
        _ => None,
    }
}

fn is_vec_usize(ty: &Type) -> bool {
    vec_element_type(ty).is_some_and(|inner| type_last_ident(inner).as_deref() == Some("usize"))
}

fn is_vec_nested_vec(ty: &Type) -> bool {
    vec_element_type(ty).is_some_and(|inner| type_last_ident(inner).as_deref() == Some("NestedVec"))
}

fn is_boyia_scalar_type(ty: &Type) -> bool {
    type_last_ident(ty).as_deref() == Some("BoyiaScalar")
}

fn is_vec_boyia_scalar(ty: &Type) -> bool {
    vec_element_type(ty).is_some_and(|inner| is_boyia_scalar_type(inner))
}

fn is_vec_string(ty: &Type) -> bool {
    vec_element_type(ty).is_some_and(|inner| type_last_ident(inner).as_deref() == Some("String"))
}

fn is_option_vec_usize(ty: &Type) -> bool {
    let Type::Path(TypePath { path, .. }) = ty else {
        return false;
    };
    let Some(seg) = path.segments.last() else {
        return false;
    };
    if seg.ident != "Option" {
        return false;
    }
    let syn::PathArguments::AngleBracketed(args) = &seg.arguments else {
        return false;
    };
    args.args.len() == 1
        && args
            .args
            .iter()
            .next()
            .and_then(|a| match a {
                syn::GenericArgument::Type(inner) => Some(is_vec_usize(inner)),
                _ => None,
            })
            == Some(true)
}

fn is_json_value_type(ty: &Type) -> bool {
    let Type::Path(TypePath { path, .. }) = ty else {
        return false;
    };
    let Some(last) = path.segments.last() else {
        return false;
    };
    if last.ident == "JsonValue" {
        return true;
    }
    last.ident == "Value"
        && path
            .segments
            .first()
            .is_some_and(|seg| seg.ident == "serde_json")
}

fn parse_sync_tuple_return(ty: &Type) -> Option<Vec<Type>> {
    let Type::Tuple(t) = ty else {
        return None;
    };
    if t.elems.is_empty() || t.elems.len() > 4 {
        return None;
    }
    Some(t.elems.iter().cloned().collect())
}

fn is_sync_callback_arg_type(ty: &Type) -> bool {
    matches!(
        type_last_ident(ty).as_deref(),
        Some("bool" | "String" | "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64")
    )
}

fn callback_arg_push(elem_ty: &Type, var: &syn::Ident) -> syn::Result<proc_macro2::TokenStream> {
    let push = match type_last_ident(elem_ty).as_deref() {
        Some("String") => quote! {
            ::boyia_plugin_sdk::builtin::builtin_sync::push_callback_string(#var, site.vm())
        },
        Some("bool") => quote! {
            ::boyia_plugin_sdk::builtin::builtin_sync::push_callback_bool(#var, site.vm())
        },
        Some("f32") => quote! {
            ::boyia_plugin_sdk::builtin::builtin_sync::push_callback_f64(#var as f64, site.vm())
        },
        Some("f64") => quote! {
            ::boyia_plugin_sdk::builtin::builtin_sync::push_callback_f64(#var, site.vm())
        },
        Some("i8" | "i16" | "i32" | "i64" | "isize") => quote! {
            ::boyia_plugin_sdk::builtin::builtin_sync::push_callback_int(#var as i64, site.vm())
        },
        Some("u8" | "u16" | "u32" | "u64" | "usize") => quote! {
            ::boyia_plugin_sdk::builtin::builtin_sync::push_callback_int(#var as i64, site.vm())
        },
        Some(other) => {
            return Err(syn::Error::new_spanned(
                elem_ty,
                format!(
                    "unsupported tuple callback arg type `{other}`; use bool, String, integer, or float"
                ),
            ));
        }
        None => {
            return Err(syn::Error::new_spanned(
                elem_ty,
                "unsupported tuple callback arg type",
            ));
        }
    };
    Ok(quote! {
        __callback_args.push(::boyia_plugin_sdk::some_or_end!(#push));
    })
}

fn async_arg_extraction(arg: &ArgInfo) -> syn::Result<proc_macro2::TokenStream> {
    let name = &arg.name;
    let index = arg.index as i32;

    if is_json_value_type(&arg.ty) {
        return Ok(quote! {
            let #name = {
                let raw = ::boyia_plugin_sdk::some_or_end!(site.arg_boyia_value(#index));
                ::boyia_plugin_sdk::some_or_end!(unsafe {
                    ::boyia_plugin_sdk::builtin::builtin_json::boyia_value_to_json(site.vm(), raw).ok()
                })
            };
        });
    }

    if arg.optional_default.is_some() {
        let default = arg.optional_default.as_ref().unwrap();
        let default_lit = default.as_str();
        if type_last_ident(&arg.ty).as_deref() != Some("String") {
            return Err(syn::Error::new_spanned(
                &arg.ty,
                "`#[optional]` is only supported on `String` parameters",
            ));
        }
        return Ok(quote! {
            let #name = site.arg_string_or(#index, #default_lit);
        });
    }

    if type_last_ident(&arg.ty).as_deref() != Some("String") {
        return Err(syn::Error::new_spanned(
            &arg.ty,
            "async builtins support `String` or `serde_json::Value` parameters",
        ));
    }

    Ok(quote! {
        let #name = ::boyia_plugin_sdk::some_or_end!(site.arg_string(#index));
    })
}

fn sync_arg_extraction(arg: &ArgInfo) -> syn::Result<proc_macro2::TokenStream> {
    let name = &arg.name;
    let index = arg.index as i32;

    if is_async_ctx_type(&arg.ty) {
        return Ok(quote! {
            let #name = ::boyia_plugin_sdk::some_or_end!(::boyia_plugin_sdk::embedder::BuiltinCtx::from_vm(site.vm()));
        });
    }

    if is_script_callback_type(&arg.ty) {
        return Err(syn::Error::new_spanned(
            &arg.ty,
            "ScriptCallback must be captured via `callback = \"persistent\"` and be the last parameter",
        ));
    }

    if arg.optional_default.is_some() {
        let default = arg.optional_default.as_ref().unwrap();
        let default_lit = default.as_str();
        if type_last_ident(&arg.ty).as_deref() != Some("String") {
            return Err(syn::Error::new_spanned(
                &arg.ty,
                "`#[optional]` is only supported on `String` parameters",
            ));
        }
        return Ok(quote! {
            let #name = site.arg_string_or(#index, #default_lit);
        });
    }

    if is_option_string(&arg.ty) {
        return Ok(quote! {
            let #name = site.arg_string(#index);
        });
    }

    if is_vec_usize(&arg.ty) {
        return Ok(quote! {
            let #name = {
                let raw = ::boyia_plugin_sdk::some_or_end!({
                    let val = unsafe {
                        ::boyia_plugin_sdk::boyia_vm::get_local_value(#index, site.vm()) as *const ::boyia_plugin_sdk::boyia_vm::BoyiaValue
                    };
                    if val.is_null() { None } else { Some(val) }
                });
                ::boyia_plugin_sdk::some_or_end!(unsafe {
                    ::boyia_plugin_sdk::builtin::builtin_vec::boyia_value_to_vec_usize(site.vm(), raw).ok()
                })
            };
        });
    }

    if is_vec_nested_vec(&arg.ty) {
        return Ok(quote! {
            let #name = {
                let raw = ::boyia_plugin_sdk::some_or_end!({
                    let val = unsafe {
                        ::boyia_plugin_sdk::boyia_vm::get_local_value(#index, site.vm()) as *const ::boyia_plugin_sdk::boyia_vm::BoyiaValue
                    };
                    if val.is_null() { None } else { Some(val) }
                });
                ::boyia_plugin_sdk::some_or_end!(unsafe {
                    ::boyia_plugin_sdk::builtin::builtin_vec::boyia_value_to_nested_vec(site.vm(), raw).ok()
                })
            };
        });
    }

    if is_vec_boyia_scalar(&arg.ty) {
        return Ok(quote! {
            let #name = ::boyia_plugin_sdk::some_or_end!(site.arg_scalar_array(#index));
        });
    }

    if is_vec_string(&arg.ty) {
        return Ok(quote! {
            let #name = ::boyia_plugin_sdk::some_or_end!(site.arg_string_array(#index));
        });
    }

    if is_json_value_type(&arg.ty) {
        return Ok(quote! {
            let #name = {
                let raw = ::boyia_plugin_sdk::some_or_end!({
                    let val = unsafe {
                        ::boyia_plugin_sdk::boyia_vm::get_local_value(#index, site.vm()) as *const ::boyia_plugin_sdk::boyia_vm::BoyiaValue
                    };
                    if val.is_null() { None } else { Some(val) }
                });
                ::boyia_plugin_sdk::some_or_end!(unsafe {
                    ::boyia_plugin_sdk::builtin::builtin_json::boyia_value_to_json(site.vm(), raw).ok()
                })
            };
        });
    }

    if is_boyia_scalar_type(&arg.ty) {
        return Ok(quote! {
            let #name = ::boyia_plugin_sdk::some_or_end!(site.arg_scalar(#index));
        });
    }

    let extract = match type_last_ident(&arg.ty).as_deref() {
        Some("String") => quote! { ::boyia_plugin_sdk::some_or_end!(site.arg_string(#index)) },
        Some("bool") => quote! { ::boyia_plugin_sdk::some_or_end!(site.arg_bool(#index)) },
        Some("i8" | "i16" | "i32") => quote! { ::boyia_plugin_sdk::some_or_end!(site.arg_i32(#index)) },
        Some("i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize") => {
            quote! { ::boyia_plugin_sdk::some_or_end!(site.arg_i64(#index)) }
        }
        Some("f32" | "f64") => quote! { ::boyia_plugin_sdk::some_or_end!(site.arg_f64(#index)) },
        Some(other) => {
            return Err(syn::Error::new_spanned(
                &arg.ty,
                format!(
                    "unsupported parameter type `{other}`; use String, bool, integer, float, Vec<usize>, Vec<NestedVec>, Vec<BoyiaScalar>, Vec<String>, or Option<String>"
                ),
            ));
        }
        None => {
            return Err(syn::Error::new_spanned(
                &arg.ty,
                "unsupported parameter type",
            ));
        }
    };

    let cast = sync_arg_cast(&arg.ty, &extract);
    Ok(quote! {
        let #name = #cast;
    })
}

fn sync_arg_cast(ty: &Type, extract: &proc_macro2::TokenStream) -> proc_macro2::TokenStream {
    match type_last_ident(ty).as_deref() {
        Some("i8") => quote! { (#extract) as i8 },
        Some("i16") => quote! { (#extract) as i16 },
        Some("u8") => quote! { (#extract) as u8 },
        Some("u16") => quote! { (#extract) as u16 },
        Some("u32") => quote! { (#extract) as u32 },
        Some("u64") => quote! { (#extract) as u64 },
        Some("usize") => quote! { (#extract) as usize },
        Some("isize") => quote! { (#extract) as isize },
        Some("f32") => quote! { (#extract) as f32 },
        _ => quote! { #extract },
    }
}

fn validate_sync_return(ty: &Type) -> syn::Result<()> {
    if matches!(ty, Type::Tuple(t) if t.elems.is_empty()) {
        return Ok(());
    }
    if let Some(elems) = parse_sync_tuple_return(ty) {
        for elem in &elems {
            if !is_sync_callback_arg_type(elem) {
                return Err(syn::Error::new_spanned(
                    elem,
                    "tuple return elements must be bool, String, integer, or float (used as callback args)",
                ));
            }
        }
        return Ok(());
    }
    if is_option_string(ty) {
        return Ok(());
    }
    if is_option_json_value(ty) {
        return Ok(());
    }
    if is_option_vec_usize(ty) {
        return Ok(());
    }
    if is_vec_boyia_scalar(ty) {
        return Ok(());
    }
    match type_last_ident(ty).as_deref() {
        Some("bool" | "String" | "Handle" | "BoyiaScalar" | "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64") => {
            Ok(())
        }
        Some(other) => Err(syn::Error::new_spanned(
            ty,
            format!(
                "unsupported return type `{other}`; use (), bool, String, Option<String>, integer, or float"
            ),
        )),
        None => Err(syn::Error::new_spanned(ty, "unsupported return type")),
    }
}

/// VM native symbol: `{work_name}_native`, unless `native = ...` overrides.
fn resolve_native_name(work_name: &syn::Ident, override_native: Option<&syn::Ident>) -> syn::Ident {
    match override_native {
        Some(id) => id.clone(),
        None => format_ident!("{}_native", work_name),
    }
}

fn expand_async_method(
    config: &AsyncMethodConfig,
    func: &ItemFn,
    struct_ty: &Type,
) -> syn::Result<proc_macro2::TokenStream> {
    let (self_arg, args) = collect_args(func, false)?;
    if self_arg != SelfArg::None {
        return Err(syn::Error::new_spanned(
            func,
            "`self` on async builtins is not supported yet; use sync methods for field access",
        ));
    }
    let mut func = func.clone();
    strip_optional_from_func(&mut func);

    let work_name = &func.sig.ident;
    let schedule_name = format_ident!("schedule_{}", work_name);
    let handler_name = format_ident!("{}_handler", work_name);
    let native_name = resolve_native_name(work_name, config.native.as_ref());
    let required_args = args
        .iter()
        .filter(|a| a.optional_default.is_none())
        .count();
    let min_locals = (required_args + 2) as i32;
    let arg_names: Vec<_> = args.iter().map(|a| &a.name).collect();
    let arg_types: Vec<_> = args.iter().map(|a| &a.ty).collect();
    let arg_extractions: Vec<_> = args
        .iter()
        .map(async_arg_extraction)
        .collect::<Result<_, _>>()?;

    let before_cb = match &config.before {
        Some(path) => quote! { #path },
        None => quote! { |_| () },
    };

    Ok(quote! {
        fn #schedule_name(
            ctx: &::boyia_plugin_sdk::embedder::BuiltinCtx,
            #( #arg_names: #arg_types, )*
            callback: ::boyia_plugin_sdk::builtin::builtin_async::ScriptCallback,
        ) -> bool {
            ctx.spawn(
                move || #struct_ty::#work_name( #( #arg_names, )* ),
                callback,
                #before_cb,
            )
        }

        fn #handler_name(site: &mut ::boyia_plugin_sdk::builtin::builtin_async::CallSite<'_>) -> ::boyia_plugin_sdk::boyia_vm::OpHandleResult {
            #( #arg_extractions )*
            let callback = ::boyia_plugin_sdk::some_or_end!(site.callback());
            site.finish(#schedule_name(site.ctx(), #( #arg_names, )* callback))
        }

        ::boyia_plugin_sdk::define_async_native!(#native_name, #min_locals, #handler_name);
    })
}

fn expand_sync_method(
    config: &SyncMethodConfig,
    func: &ItemFn,
    struct_ty: &Type,
) -> syn::Result<proc_macro2::TokenStream> {
    let (self_arg, args) = collect_args(func, config.varargs)?;
    let mut func = func.clone();
    strip_optional_from_func(&mut func);

    let return_ty = match &func.sig.output {
        syn::ReturnType::Default => syn::parse_quote! { () },
        syn::ReturnType::Type(_, ty) => (**ty).clone(),
    };
    validate_sync_return(&return_ty)?;
    let tuple_return = parse_sync_tuple_return(&return_ty);
    if config.callback == SyncCallbackMode::Persistent {
        if self_arg == SelfArg::None {
            return Err(syn::Error::new_spanned(
                func,
                "`callback = \"persistent\"` requires a method with `self` to persist callback state",
            ));
        }
        if tuple_return.is_none() {
            return Err(syn::Error::new_spanned(
                &func.sig.output,
                "`callback = \"persistent\"` requires a non-empty tuple return to describe callback argument schema",
            ));
        }
    }
    if config.callback == SyncCallbackMode::Owned && tuple_return.is_some() {
        return Err(syn::Error::new_spanned(
            &func.sig.output,
            "`callback = \"owned\"` cannot be combined with a tuple return",
        ));
    }
    // owned: the callback is captured by the macro and injected as the last work argument,
    // so it is neither a script argument nor something the work fn declares in its body.
    let owned_callback = if config.callback == SyncCallbackMode::Owned {
        match args.last() {
            Some(last) if is_script_callback_type(&last.ty) => Some(&last.name),
            _ => {
                return Err(syn::Error::new_spanned(
                    &func.sig,
                    "`callback = \"owned\"` requires the last parameter to be `ScriptCallback`",
                ))
            }
        }
    } else {
        None
    };
    let normal_args: &[ArgInfo] = match owned_callback {
        Some(_) => &args[..args.len() - 1],
        None => args.as_slice(),
    };

    let work_name = &func.sig.ident;
    let handler_name = format_ident!("{}_handler", work_name);
    let native_name = resolve_native_name(work_name, config.native.as_ref());
    // `varargs`: the last declared parameter is a `Vec<BoyiaScalar>`/`Vec<String>` sink
    // that absorbs every remaining script argument; it does not occupy a fixed slot.
    // The bool is `true` for `Vec<BoyiaScalar>`, `false` for `Vec<String>`.
    let varargs_sink: Option<(&ArgInfo, bool)> = if config.varargs {
        if owned_callback.is_some() {
            return Err(syn::Error::new_spanned(
                &func.sig,
                "`varargs` cannot be combined with `callback = \"owned\"`",
            ));
        }
        match normal_args.last() {
            Some(last) if is_vec_boyia_scalar(&last.ty) => Some((last, true)),
            Some(last) if is_vec_string(&last.ty) => Some((last, false)),
            _ => {
                return Err(syn::Error::new_spanned(
                    &func.sig,
                    "`varargs` requires the last parameter to be `Vec<BoyiaScalar>` or `Vec<String>`",
                ))
            }
        }
    } else {
        None
    };
    let fixed_args: &[ArgInfo] = if varargs_sink.is_some() {
        &normal_args[..normal_args.len() - 1]
    } else {
        normal_args
    };
    let has_callback_slot = tuple_return.is_some() || config.callback != SyncCallbackMode::None;
    let required_args = fixed_args
        .iter()
        .filter(|a| a.consumes_script_arg && a.optional_default.is_none())
        .count();
    let min_locals = if has_callback_slot {
        if self_arg != SelfArg::None {
            (required_args + 3) as i32
        } else {
            (required_args + 2) as i32
        }
    } else if self_arg != SelfArg::None {
        (required_args + 2) as i32
    } else {
        (required_args + 1) as i32
    };
    let arg_names: Vec<_> = normal_args.iter().map(|a| &a.name).collect();
    let mut arg_extractions: Vec<proc_macro2::TokenStream> = fixed_args
        .iter()
        .map(sync_arg_extraction)
        .collect::<Result<_, _>>()?;
    if let Some((sink, is_scalar)) = varargs_sink {
        let sink_name = &sink.name;
        let fixed_count = fixed_args.len() as i32;
        let trailing = if has_callback_slot { 2i32 } else { 1i32 };
        let collect = if is_scalar {
            quote! { site.vararg_scalars(#fixed_count + 1, #trailing) }
        } else {
            quote! { site.vararg_strings(#fixed_count + 1, #trailing) }
        };
        arg_extractions.push(quote! {
            let #sink_name = ::boyia_plugin_sdk::some_or_end!(#collect);
        });
    }
    let call_arg_names: Vec<proc_macro2::TokenStream> = arg_names
        .iter()
        .map(|name| quote! { #name })
        .collect();

    let work_args = if owned_callback.is_some() {
        quote! { #( #call_arg_names, )* __boyia_owned_callback }
    } else {
        quote! { #( #call_arg_names, )* }
    };

    let work_call = if self_arg != SelfArg::None {
        quote! { #struct_ty::#work_name(state, #work_args) }
    } else {
        quote! { #struct_ty::#work_name( #work_args ) }
    };

    let (state_prelude, state_epilogue) = if self_arg != SelfArg::None {
        let access = match self_arg {
            SelfArg::Ref => quote! {
                ::boyia_plugin_sdk::boyia_gc::boyia_native_ref::<#struct_ty>(class_body, &mut *rt)
            },
            SelfArg::Mut => quote! {
                ::boyia_plugin_sdk::boyia_gc::boyia_native_mut::<#struct_ty>(class_body, &mut *rt)
            },
            SelfArg::None => unreachable!(),
        };
        (
            quote! {
                let class_body = ::boyia_plugin_sdk::some_or_end!(site.this_function());
                let rt = unsafe { ::boyia_plugin_sdk::boyia_vm::get_runtime_from_vm(site.vm()) };
                if rt.is_null() {
                    return ::boyia_plugin_sdk::boyia_vm::OpHandleResult::kOpResultEnd;
                }
                let state = unsafe { #access };
            },
            quote! {},
        )
    } else {
        (quote! {}, quote! {})
    };

    let persistent_bind = if config.callback == SyncCallbackMode::Persistent {
        let method_suffix = method_suffix_ident(&config.method.value());
        let bind_fn = format_ident!("__boyia_bind_{}", method_suffix);
        quote! {
            let __persistent_cb = ::boyia_plugin_sdk::some_or_end!(site.capture_callback_persistent());
            let __persistent_ctx = ::boyia_plugin_sdk::some_or_end!(::boyia_plugin_sdk::embedder::BuiltinCtx::from_vm(site.vm()));
            state.#bind_fn(__persistent_ctx, __persistent_cb);
        }
    } else {
        quote! {}
    };

    let owned_capture = if owned_callback.is_some() {
        quote! {
            let __boyia_owned_callback = ::boyia_plugin_sdk::some_or_end!(
                site.capture_callback_persistent()
            );
        }
    } else {
        quote! {}
    };

    let finish = if config.callback == SyncCallbackMode::Persistent {
        quote! {
            let __sync_result = #work_call;
            #state_epilogue
            let _ = __sync_result;
            ::boyia_plugin_sdk::builtin::builtin_sync::set_sync_return((), site.vm())
        }
    } else if let Some(tuple_elems) = &tuple_return {
        let tuple_vars: Vec<_> = (0..tuple_elems.len())
            .map(|i| format_ident!("__tuple_{}", i))
            .collect();
        let callback_pushes: Vec<_> = tuple_elems
            .iter()
            .zip(&tuple_vars)
            .map(|(ty, var)| callback_arg_push(ty, var))
            .collect::<Result<_, _>>()?;
        quote! {
            let __callback = ::boyia_plugin_sdk::some_or_end!(site.capture_callback());
            let __sync_result = #work_call;
            #state_epilogue
            let (#( #tuple_vars, )*) = __sync_result;
            let mut __callback_args = Vec::new();
            #( #callback_pushes )*
            let _ = ::boyia_plugin_sdk::builtin::builtin_async::invoke_script_callback(
                site.vm(),
                __callback,
                &mut __callback_args,
            );
            ::boyia_plugin_sdk::builtin::builtin_sync::set_sync_return((), site.vm())
        }
    } else if is_option_vec_usize(&return_ty) {
        quote! {
            let __sync_result = #work_call;
            #state_epilogue
            match __sync_result {
                Some(v) => ::boyia_plugin_sdk::builtin::builtin_vec::set_sync_vec_usize_return(v, site.vm()),
                None => ::boyia_plugin_sdk::boyia_vm::OpHandleResult::kOpResultEnd,
            }
        }
    } else if is_vec_boyia_scalar(&return_ty) {
        quote! {
            let __sync_result = #work_call;
            #state_epilogue
            ::boyia_plugin_sdk::builtin::builtin_sync::set_sync_vec_scalar_return(__sync_result, site.vm())
        }
    } else if is_option_json_value(&return_ty) {
        quote! {
            let __sync_result = #work_call;
            #state_epilogue
            match __sync_result {
                Some(j) => ::boyia_plugin_sdk::builtin::builtin_json::set_sync_json_return(j, site.vm()),
                None => ::boyia_plugin_sdk::boyia_vm::OpHandleResult::kOpResultEnd,
            }
        }
    } else {
        quote! {
            let __sync_result = #work_call;
            #state_epilogue
            ::boyia_plugin_sdk::builtin::builtin_sync::set_sync_return(__sync_result, site.vm())
        }
    };

    Ok(quote! {
        fn #handler_name(site: &mut ::boyia_plugin_sdk::builtin::builtin_sync::SyncCallSite<'_>) -> ::boyia_plugin_sdk::boyia_vm::OpHandleResult {
            #state_prelude
            #persistent_bind
            #owned_capture
            #( #arg_extractions )*
            #finish
        }

        ::boyia_plugin_sdk::define_sync_native!(#native_name, #min_locals, #handler_name);
    })
}

fn impl_fn_to_item_fn(method: &ImplItemFn) -> syn::Result<ItemFn> {
    Ok(ItemFn {
        attrs: method.attrs.clone(),
        vis: method.vis.clone(),
        sig: method.sig.clone(),
        block: Box::new(method.block.clone()),
    })
}

fn expand_class(class_config: &ClassConfig, imp: &ItemImpl) -> syn::Result<proc_macro2::TokenStream> {
    if imp.trait_.is_some() {
        return Err(syn::Error::new_spanned(
            imp,
            "`#[boyia_class]` requires an inherent `impl Type { ... }`, not a trait impl",
        ));
    }

    let struct_ty = imp.self_ty.clone();
    let mut needs_native_object = false;

    let mut method_expansions = Vec::new();
    let mut impl_methods = Vec::new();
    let mut attach_calls = Vec::new();

    for item in &imp.items {
        let ImplItem::Fn(method) = item else {
            return Err(syn::Error::new_spanned(
                item,
                "`#[boyia_class]` impl may only contain builtin functions",
            ));
        };
        let mut func = impl_fn_to_item_fn(method)?;
        let Some(kind) = take_attr_config(&mut func.attrs)? else {
            return Err(syn::Error::new_spanned(
                method,
                "functions inside `#[boyia_class]` must have `#[boyia_async_builtin(...)]` or `#[boyia_sync_builtin(...)]`",
            ));
        };

        let work_name = &func.sig.ident;
        let (method_lit, native_name) = match &kind {
            BuiltinKind::Async(cfg) => {
                method_expansions.push(expand_async_method(cfg, &func, &struct_ty)?);
                (
                    &cfg.method,
                    resolve_native_name(work_name, cfg.native.as_ref()),
                )
            }
            BuiltinKind::Sync(cfg) => {
                let (self_arg, _) = collect_args(&func, false)?;
                if self_arg != SelfArg::None {
                    needs_native_object = true;
                }
                method_expansions.push(expand_sync_method(cfg, &func, &struct_ty)?);
                (
                    &cfg.method,
                    resolve_native_name(work_name, cfg.native.as_ref()),
                )
            }
        };

        strip_optional_from_func(&mut func);
        impl_methods.push(quote! { #func });

        attach_calls.push(quote! {
            ::boyia_plugin_sdk::builtin::builtin_async::attach_method(gen_id, #method_lit, #native_name, class_body, vm);
        });
    }

    if method_expansions.is_empty() {
        return Err(syn::Error::new_spanned(
            imp,
            "`#[boyia_class]` impl must contain at least one builtin function",
        ));
    }

    let class_name = &class_config.name;
    let registrar = &class_config.registrar;

    let attach_props = if needs_native_object {
        quote! {
            fn __boyia_attach_native_ptr<T: ::boyia_plugin_sdk::boyia_gc::NativePropTrait>(
                class_body: *mut ::boyia_plugin_sdk::boyia_vm::BoyiaFunction,
                gen_id: &mut dyn FnMut(&str) -> ::boyia_plugin_sdk::boyia_vm::LUintPtr,
            ) {
                unsafe { ::boyia_plugin_sdk::boyia_gc::attach_native_ptr_slot(class_body, gen_id); }
            }
            __boyia_attach_native_ptr::<#struct_ty>(class_body, gen_id);
        }
    } else {
        quote! {}
    };

    let native_object_assert = if needs_native_object {
        quote! {
            const _: () = {
                fn __boyia_assert_native_prop<T: ::boyia_plugin_sdk::boyia_gc::NativePropTrait>() {}
                fn __boyia_check_native_prop() {
                    __boyia_assert_native_prop::<#struct_ty>();
                }
            };
        }
    } else {
        quote! {}
    };

    Ok(quote! {
        #native_object_assert

        impl #struct_ty {
            #( #impl_methods )*
        }

        #( #method_expansions )*

        pub fn #registrar(
            vm: &mut ::boyia_plugin_sdk::boyia_vm::BoyiaVM,
            gen_id: &mut dyn FnMut(&str) -> ::boyia_plugin_sdk::boyia_vm::LUintPtr,
        ) {
            ::boyia_plugin_sdk::builtin::builtin_async::register_async_builtin_class(vm, gen_id, #class_name, |class_body, vm, gen_id| {
                #attach_props
                #( #attach_calls )*
            });
        }
    })
}

// ---------------------------------------------------------------------------
// `#[boyia_native_object]` — struct fields in `Box<T>` with vtable GC (`nativePtr`)
// ---------------------------------------------------------------------------

struct BoyiaFieldAttr {
    skip: bool,
    init: Option<Expr>,
}

fn parse_boyia_field(attrs: &[Attribute]) -> syn::Result<Option<BoyiaFieldAttr>> {
    for attr in attrs {
        if !attr.path().is_ident("boyia_field") {
            continue;
        }
        let mut skip = false;
        let mut init = None;
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("skip") {
                skip = true;
                Ok(())
            } else if meta.path.is_ident("init") {
                let value: LitStr = meta.value()?.parse()?;
                init = Some(syn::parse_str(&value.value())?);
                Ok(())
            } else {
                Err(meta.error(
                    "unknown `#[boyia_field(...)]` key; use `skip` and/or `init = \"expr\"`",
                ))
            }
        })?;
        if !skip && init.is_none() {
            return Err(syn::Error::new_spanned(
                attr,
                "`#[boyia_field]` requires `skip` and/or `init = \"expr\"`",
            ));
        }
        return Ok(Some(BoyiaFieldAttr { skip, init }));
    }
    Ok(None)
}

fn is_option_type(ty: &Type) -> bool {
    let Type::Path(TypePath { path, .. }) = ty else {
        return false;
    };
    path.segments
        .last()
        .map(|seg| seg.ident == "Option")
        .unwrap_or(false)
}

fn parse_field_default(attrs: &[Attribute]) -> Option<String> {
    for attr in attrs {
        let is_default = attr.path().is_ident("boyia_field_default");
        if !is_default {
            continue;
        }
        if let Meta::NameValue(nv) = &attr.meta {
            if let Expr::Lit(ExprLit {
                lit: Lit::Str(s), ..
            }) = &nv.value
            {
                return Some(s.value());
            }
        }
    }
    None
}

fn field_default_init(field: &Field) -> syn::Result<proc_macro2::TokenStream> {
    let name = field.ident.as_ref().ok_or_else(|| {
        syn::Error::new_spanned(field, "tuple struct fields are not supported by `#[boyia_native_object]`")
    })?;
    let ty = &field.ty;

    if let Some(BoyiaFieldAttr { skip, init }) = parse_boyia_field(&field.attrs)? {
        if let Some(expr) = init {
            return Ok(quote! { #name: #expr, });
        }
        if skip {
            if is_option_type(ty) {
                return Ok(quote! { #name: None, });
            }
            return Err(syn::Error::new_spanned(
                field,
                "`#[boyia_field(skip)]` on non-`Option` fields requires `init = \"expr\"`",
            ));
        }
    }

    let default_lit = parse_field_default(&field.attrs);
    let type_name = type_last_ident(ty).unwrap_or_default();

    let init = match type_name.as_str() {
        "bool" => {
            let v = default_lit.as_deref() == Some("true");
            quote! { #v }
        }
        "String" => {
            let v = default_lit.unwrap_or_default();
            quote! { #v.to_string() }
        }
        "f32" | "f64" => {
            let v: f64 = default_lit.as_deref().and_then(|s| s.parse().ok()).unwrap_or(0.0);
            quote! { #v as #ty }
        }
        "u64" | "usize" => {
            let v: u64 = default_lit.as_deref().and_then(|s| s.parse().ok()).unwrap_or(0);
            quote! { #v as #ty }
        }
        "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" => {
            let v: i64 = default_lit.as_deref().and_then(|s| s.parse().ok()).unwrap_or(0);
            quote! { #v as #ty }
        }
        other => {
            return Err(syn::Error::new_spanned(
                ty,
                format!(
                    "unsupported field type `{other}` in `#[boyia_native_object]`; \
                     use bool, integer types, float types, String, \
                     `#[boyia_field(skip)]`, or `#[boyia_field(init = \"...\")]`"
                ),
            ));
        }
    };

    Ok(quote! { #name: #init, })
}

fn expand_boyia_native_object(
    item: &ItemStruct,
    config: &NativeObjectConfig,
) -> syn::Result<proc_macro2::TokenStream> {
    let struct_name = &item.ident;
    let generics = &item.generics;

    let fields = match &item.fields {
        Fields::Named(named) => &named.named,
        _ => {
            return Err(syn::Error::new_spanned(
                item,
                "`#[boyia_native_object]` requires a struct with named fields",
            ));
        }
    };

    if fields.is_empty() {
        return Err(syn::Error::new_spanned(
            item,
            "`#[boyia_native_object]` requires at least one field",
        ));
    }

    let mut struct_item = item.clone();
    struct_item.attrs.retain(|a| {
        !a.path().is_ident("boyia_native_object") && !a.path().is_ident("boyia_field_default")
    });
    struct_item.attrs.push(syn::parse_quote! { #[repr(C)] });

    for field in struct_item.fields.iter_mut() {
        field.attrs.retain(|a| {
            !a.path().is_ident("boyia_field_default") && !a.path().is_ident("boyia_field")
        });
    }

    let hdr_field: Field = syn::parse_quote! {
        __boyia_hdr: ::boyia_plugin_sdk::boyia_gc::NativePropHeader
    };
    if let Fields::Named(ref mut named) = struct_item.fields {
        named.named.insert(0, hdr_field);
        for cb in &config.persistent_callbacks {
            let suffix = method_suffix_ident(&cb.value());
            let ctx_ident = format_ident!("__boyia_ctx_{}", suffix);
            let cb_ident = format_ident!("__boyia_cb_{}", suffix);
            let ctx_field: Field = syn::parse_quote! {
                #[allow(dead_code)]
                #ctx_ident: Option<::boyia_plugin_sdk::embedder::BuiltinCtx>
            };
            let cb_field: Field = syn::parse_quote! {
                #[allow(dead_code)]
                #cb_ident: Option<::boyia_plugin_sdk::builtin::builtin_async::ScriptCallback>
            };
            named.named.push(ctx_field);
            named.named.push(cb_field);
        }
    }

    let mut default_fields = Vec::new();
    for field in fields {
        default_fields.push(field_default_init(field)?);
    }
    for cb in &config.persistent_callbacks {
        let suffix = method_suffix_ident(&cb.value());
        let ctx_field = format_ident!("__boyia_ctx_{}", suffix);
        let cb_field = format_ident!("__boyia_cb_{}", suffix);
        default_fields.push(quote! { #ctx_field: None, });
        default_fields.push(quote! { #cb_field: None, });
    }

    let mut persistent_helpers = Vec::new();
    for cb in &config.persistent_callbacks {
        let suffix = method_suffix_ident(&cb.value());
        let bind_fn = format_ident!("__boyia_bind_{}", suffix);
        let release_fn = format_ident!("__boyia_release_{}", suffix);
        let callback_fn = format_ident!("__boyia_callback_{}", suffix);
        let emit_fn = format_ident!("__boyia_emit_{}", suffix);
        let ctx_field = format_ident!("__boyia_ctx_{}", suffix);
        let cb_field = format_ident!("__boyia_cb_{}", suffix);
        persistent_helpers.push(quote! {
            fn #bind_fn(
                &mut self,
                ctx: ::boyia_plugin_sdk::embedder::BuiltinCtx,
                callback: ::boyia_plugin_sdk::builtin::builtin_async::ScriptCallback,
            ) {
                self.#release_fn();
                self.#ctx_field = Some(ctx);
                self.#cb_field = Some(callback);
            }

            fn #release_fn(&mut self) {
                let Some(callback) = self.#cb_field.take() else {
                    return;
                };
                let Some(ctx) = self.#ctx_field.as_ref().cloned() else {
                    return;
                };
                let _ = ctx.post_runtime_task(move |runtime| {
                    let vm_ptr = runtime.vm();
                    if vm_ptr.is_null() {
                        return;
                    }
                    let Some(vm) = (unsafe { ::boyia_plugin_sdk::boyia_vm::vm_from_void(vm_ptr) }) else {
                        return;
                    };
                    ::boyia_plugin_sdk::builtin::builtin_async::release_script_callback(vm, callback);
                });
            }

            fn #callback_fn(
                &self,
            ) -> Option<(
                ::boyia_plugin_sdk::embedder::BuiltinCtx,
                ::boyia_plugin_sdk::builtin::builtin_async::ScriptCallback,
            )> {
                Some((self.#ctx_field.as_ref()?.clone(), self.#cb_field.as_ref()?.clone()))
            }

            fn #emit_fn<F>(
                ctx: ::boyia_plugin_sdk::embedder::BuiltinCtx,
                callback: ::boyia_plugin_sdk::builtin::builtin_async::ScriptCallback,
                build_args: F,
            ) -> bool
            where
                F: FnOnce(&mut ::boyia_plugin_sdk::boyia_vm::BoyiaVM) -> Option<Vec<::boyia_plugin_sdk::boyia_vm::BoyiaValue>> + Send + 'static,
            {
                ctx.post_runtime_task(move |runtime| {
                    let vm_ptr = runtime.vm();
                    if vm_ptr.is_null() {
                        return;
                    }
                    let Some(vm) = (unsafe { ::boyia_plugin_sdk::boyia_vm::vm_from_void(vm_ptr) }) else {
                        return;
                    };
                    let Some(mut args) = build_args(vm) else {
                        return;
                    };
                    let _ = ::boyia_plugin_sdk::builtin::builtin_async::invoke_script_callback_persistent(
                        vm,
                        callback,
                        &mut args,
                    );
                })
            }
        });
    }

    Ok(quote! {
        #struct_item

        impl #struct_name #generics {
            fn boyia_new_header() -> ::boyia_plugin_sdk::boyia_gc::NativePropHeader {
                ::boyia_plugin_sdk::boyia_gc::NativePropHeader::new(&<Self as ::boyia_plugin_sdk::boyia_gc::NativePropTrait>::VTABLE)
            }
            #( #persistent_helpers )*
        }

        impl ::boyia_plugin_sdk::boyia_gc::NativePropTrait for #struct_name #generics {
            const VTABLE: ::boyia_plugin_sdk::boyia_gc::NativePropVTable = ::boyia_plugin_sdk::boyia_gc::NativePropVTable {
                mark_fn: Self::native_mark,
                flag_fn: Self::native_flag,
                drop_fn: Self::native_drop,
            };

            fn boyia_default() -> Self {
                Self {
                    __boyia_hdr: Self::boyia_new_header(),
                    #( #default_fields )*
                }
            }

            unsafe fn native_drop(ptr: *mut ::boyia_plugin_sdk::boyia_vm::LVoid) {
                let _ = Box::from_raw(ptr as *mut Self);
            }
        }
    })
}

/// ```ignore
/// #[boyia_native_object]
/// struct ConfigBuiltins {
///     #[boyia_field_default = "false"]
///     debug: bool,
///     timeout_ms: u64,
/// }
///
/// #[boyia_native_object]
/// struct WebSocketServerBuiltins {
///     #[boyia_field_default = "0"]
///     port: u64,
///     #[boyia_field(skip)]
///     runtime: Option<ServerRuntime>,
/// }
/// ```
#[proc_macro_attribute]
pub fn boyia_native_object(attr: TokenStream, item: TokenStream) -> TokenStream {
    let config = parse_macro_input!(attr as NativeObjectConfig);
    let item = parse_macro_input!(item as ItemStruct);

    match expand_boyia_native_object(&item, &config) {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

/// ```ignore
/// struct FileBuiltins;
///
/// #[boyia_class(name = "File", registrar = builtin_file_class)]
/// impl FileBuiltins {
///     #[boyia_async_builtin(method = "read")]
///     fn file_read(path: String) -> AsyncBuiltinResult { ... }
///
///     #[boyia_sync_builtin(method = "isAbsolute")]
///     fn file_is_absolute(path: String) -> bool { ... }
///
///     // `callback = "owned"`: the plugin keeps the callback for a later invocation
///     // (timers, event sources) and must invoke or release it exactly once.
///     #[boyia_sync_builtin(method = "setTimeout", callback = "owned")]
///     fn set_timeout(ctx: BuiltinCtx, ms: usize, callback: ScriptCallback) -> usize { ... }
/// }
/// ```
#[proc_macro_attribute]
pub fn boyia_class(attr: TokenStream, item: TokenStream) -> TokenStream {
    let class_config = parse_macro_input!(attr as ClassConfig);
    let imp = parse_macro_input!(item as ItemImpl);

    match expand_class(&class_config, &imp) {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
}
