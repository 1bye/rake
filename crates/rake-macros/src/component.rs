use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::visit_mut::VisitMut;
use syn::{FnArg, ItemFn, Pat, ReturnType, Stmt, Type, parse_quote};

pub(super) fn expand(args: TokenStream, mut function: ItemFn) -> syn::Result<TokenStream> {
    let mut force_view = false;
    let mut cache = None;
    let mut cache_disabled = false;

    let options = syn::parse::Parser::parse2(
        syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
        args,
    )?;

    for option in options {
        match option {
            syn::Meta::Path(path) if path.is_ident("view") => force_view = true,
            syn::Meta::NameValue(value) if value.path.is_ident("cached") => match value.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(value),
                    ..
                }) => cache = Some(value),
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Bool(value),
                    ..
                }) if !value.value => cache_disabled = true,
                other => {
                    return Err(syn::Error::new_spanned(
                        other,
                        "cached expects false or a class string with definite dimensions",
                    ));
                }
            },
            other => return Err(syn::Error::new_spanned(other, "expected view or cached")),
        }
    }

    if function.sig.asyncness.is_some()
        || function.sig.constness.is_some()
        || function.sig.unsafety.is_some()
        || function.sig.abi.is_some()
    {
        return Err(syn::Error::new_spanned(
            &function.sig,
            "components must be ordinary synchronous functions",
        ));
    }

    if matches!(function.sig.output, ReturnType::Default) {
        return Err(syn::Error::new_spanned(
            &function.sig,
            "components must return an element",
        ));
    }

    if let Some(param) = portable_backend_param(&function) {
        if force_view || cache.is_some() || cache_disabled {
            return Err(syn::Error::new_spanned(
                &function.sig,
                "portable components do not support the view or cached options",
            ));
        }

        return expand_portable(function, &param);
    }

    reject_unparameterised_setup(&function)?;

    let output = &function.sig.output;
    let rake = crate::facade()?;
    let name = &function.sig.ident;
    let vis = &function.vis;
    let attrs = &function.attrs;
    let generics = &function.sig.generics;
    let mut fields = Vec::new();
    let mut names = Vec::new();
    let mut types = Vec::new();
    let mut rest = None;
    let mut tracked = Vec::new();
    let mut tracked_types = Vec::new();
    let mut context = None;
    let mut context_type = None;

    for argument in &function.sig.inputs {
        let FnArg::Typed(argument) = argument else {
            return Err(syn::Error::new_spanned(
                argument,
                "component methods are not supported",
            ));
        };

        let Pat::Ident(pattern) = &*argument.pat else {
            return Err(syn::Error::new_spanned(
                &argument.pat,
                "use a named component property",
            ));
        };

        let ident = &pattern.ident;
        let ty = &argument.ty;

        if is_setup(ty) {
            if let Type::Reference(reference) = &**ty
                && let Type::Path(path) = &*reference.elem
            {
                context_type = Some(path.path.clone());
            }

            if context.replace(ident.clone()).is_some() {
                return Err(syn::Error::new_spanned(
                    argument,
                    "a component accepts one Setup parameter",
                ));
            }

            continue;
        }

        let attrs = &argument.attrs;

        if attrs.iter().any(|attr| attr.path().is_ident("rest")) && rest.replace(ident).is_some() {
            return Err(syn::Error::new_spanned(
                argument,
                "a component accepts one rest property",
            ));
        }

        if attrs.iter().any(|attr| {
            attr.path().is_ident("prop")
                && attr.meta.require_list().is_ok_and(|meta| {
                    meta.tokens
                        .to_string()
                        .split(',')
                        .any(|value| value.trim() == "track")
                })
        }) {
            tracked.push(ident);
            tracked_types.push(ty);
        }

        let ty = if attrs.iter().any(|attr| attr.path().is_ident("event")) {
            quote!(#rake::reactive::Event<#ty>)
        } else {
            quote!(#ty)
        };

        fields.push(quote!(#(#attrs)* #[doc = "Component input."] pub #ident: #ty));
        names.push(ident);
        types.push(ty);
    }

    let named_props = names.len() == 1 && names[0] == "props";
    let stateful = force_view || context.is_some();

    if context.is_some()
        && !function.sig.inputs.last().is_some_and(
            |argument| matches!(argument, FnArg::Typed(argument) if is_setup(&argument.ty)),
        )
    {
        return Err(syn::Error::new_spanned(
            &function.sig.inputs,
            "Setup must be the final component parameter",
        ));
    }

    if !stateful && !tracked.is_empty() {
        return Err(syn::Error::new_spanned(
            tracked[0],
            "tracked props require a Setup parameter",
        ));
    }

    if stateful && names.iter().any(|name| *name == "id") {
        return Err(syn::Error::new_spanned(
            name,
            "id is reserved for stateful component identity",
        ));
    }

    let mut implementation = generics.clone();

    if stateful {
        for ty in &tracked_types {
            implementation
                .make_where_clause()
                .predicates
                .push(parse_quote!(#ty: PartialEq));
        }

        for ty in &types {
            implementation
                .make_where_clause()
                .predicates
                .push(parse_quote!(#ty: Clone + 'static));
        }
    }

    let (impl_generics, _, where_clause) = implementation.split_for_impl();
    let (_, type_generics, _) = generics.split_for_impl();
    let identity = stateful.then(|| quote!(#[doc = "Stable component identity within its parent."] pub id: #rake::gpui::ElementId,));
    let clone = stateful.then(|| quote!(#[derive(Clone)] #[props(stateful)]));
    let stretched = format_ident!("__rake_stretched", span = proc_macro2::Span::mixed_site());
    let mut stretch = false;

    let body = if stateful {
        let mut tail = match function.block.stmts.pop() {
            Some(Stmt::Expr(tail, None)) => tail,
            Some(Stmt::Macro(statement)) if statement.semi_token.is_none() => {
                syn::Expr::Macro(syn::ExprMacro {
                    attrs: statement.attrs,
                    mac: statement.mac,
                })
            }
            _ => {
                return Err(syn::Error::new_spanned(
                    &function.block,
                    "the final expression must render the component",
                ));
            }
        };

        let style = if cache_disabled || (rest.is_some() && cache.is_none()) {
            None
        } else if let Some(classes) = cache {
            if let syn::Expr::Macro(expression) = &tail
                && expression
                    .mac
                    .path
                    .segments
                    .last()
                    .is_some_and(|segment| segment.ident == "view")
            {
                syn::parse2::<rake_view_syntax::View>(expression.mac.tokens.clone())?
                    .validate_cache_root()?;
            }

            let markup: rake_view_syntax::View = syn::parse2(quote!(<div class=#classes/>))?;

            Some(markup.cache_style(&rake)?.ok_or_else(|| {
                syn::Error::new_spanned(
                    classes,
                    "cached requires explicit width and height without positioning, hidden, or variants",
                )
            })?)
        } else if let syn::Expr::Macro(expression) = &tail {
            if expression
                .mac
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "view")
            {
                syn::parse2::<rake_view_syntax::View>(expression.mac.tokens.clone())?
                    .cache_style(&rake)?
            } else {
                None
            }
        } else {
            None
        };

        if !cache_disabled
            && rest.is_none()
            && style.is_none()
            && let syn::Expr::Macro(expression) = &tail
            && expression
                .mac
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "view")
        {
            let mut view: rake_view_syntax::View = syn::parse2(expression.mac.tokens.clone())?;

            if view.stretch_root(&stretched) {
                stretch = true;
                let context = context
                    .clone()
                    .unwrap_or_else(|| syn::Ident::new("cx", name.span()));

                view.use_reactive_context(&context);
                tail = syn::parse2(view.expand_unified(&rake)?)?;
            }
        }

        let mounted = if stretch {
            quote!(if #stretched && !__changed {
                use #rake::gpui::Styled as _;
                #rake::gpui::IntoElement::into_any_element(__view.cached(
                    #rake::gpui::StyleRefinement::default().flex_1().min_w_0().min_h_0().size_full()
                ))
            } else {
                #rake::gpui::IntoElement::into_any_element(__view)
            })
        } else {
            style.map_or_else(|| quote!(#rake::gpui::IntoElement::into_any_element(__view)), |style| quote!(if __changed { #rake::gpui::IntoElement::into_any_element(__view) } else { #rake::gpui::IntoElement::into_any_element(__view.cached(#style)) }))
        };

        let setup = &function.block.stmts;

        crate::setup_reads::validate(setup, &tracked)?;
        let tracked_storage: Vec<_> = tracked
            .iter()
            .map(|name| format_ident!("__rake_tracked_{name}"))
            .collect();

        let context_type = context_type
            .map(|mut path| {
                path.segments.last_mut().unwrap().arguments =
                    syn::PathArguments::AngleBracketed(parse_quote!(<'_, '_, _>));

                quote!(#path)
            })
            .unwrap_or_else(|| quote!(#rake::reactive::Setup<'_, '_, _>));

        let context = context.unwrap_or_else(|| syn::Ident::new("cx", name.span()));

        if let Some(rest) = rest {
            tail = forward_rest(tail, rest, &context, &rake)?;
        } else {
            RenderContext(&context).visit_expr_mut(&mut tail);
        }

        let instrumented = setup.iter().map(|statement| {
            let mut tokens = quote!(#statement);

            if let Stmt::Local(local) = statement
                && let Pat::Ident(binding) = &local.pat
                && let Some(init) = &local.init
                && let syn::Expr::MethodCall(call) = &*init.expr
                && matches!(
                    call.method.to_string().as_str(),
                    "signal" | "memo" | "resource"
                )
            {
                let method = format_ident!("inspect_{}", call.method);
                let binding = &binding.ident;

                tokens.extend(quote!(#context.#method(stringify!(#binding), #binding);));
            }

            tokens
        });

        let setup_hash = quote!(#(#tracked)* #(#setup)*)
            .to_string()
            .bytes()
            .fold(0xcbf29ce484222325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            });

        let default_stretch = (!stretch).then(|| quote!(let #stretched = false;));

        quote! {
            #default_stretch
            let __id = self.id.clone();
            let mut __props = Some(self);
            let __view = window.with_id(#setup_hash, |window| {
                window.use_keyed_state(__id, cx, |window, __component_cx| {
                    let __props = __props.take().expect("mount consumes its props once");
                    #rake::reactive::ComponentView::observe_release(__component_cx);
                    let mut __setup = #rake::reactive::Setup::new(window, __component_cx);
                    let #context: &mut #context_type = &mut __setup;
                    #(let #names = __props.#names.clone();)*
                    #(let #tracked_storage = #context.signal(#tracked.clone());
                      let #tracked = #rake::reactive::Memo::from_signal(#tracked_storage);)*
                    #(#instrumented)*
                    let __render = move |__props: &Self, window: &mut #rake::gpui::Window, #context: &mut #rake::gpui::App, #stretched: bool| {
                        #(let #names = __props.#names.clone();)*
                        #rake::gpui::IntoElement::into_any_element(#tail)
                    };
                    __setup.finish_with(__props, __render, move |__props, cx| {
                        #(#tracked_storage.set_prop(cx, __props.#tracked.clone());)*
                    }, #stretched)
                })
            });
            let __changed = __props.is_some_and(|props| {
                use #rake::__private::EquivalentProp as _;
                let (previous, previous_stretch) = __view.read(cx).props();
                if previous_stretch == #stretched #(&& (&#rake::__private::PropComparison(&previous.#names, &props.#names)).equivalent())* {
                    return false;
                }
                __view.update(cx, |view, cx| view.set_props(props, #stretched, cx));
                true
            });
            #mounted
        }
    } else {
        let context = syn::Ident::new("cx", name.span());

        if let Some(rest) = rest {
            let last = function
                .block
                .stmts
                .last_mut()
                .ok_or_else(|| syn::Error::new_spanned(name, "rest requires a view! root"))?;

            let expression = match last {
                Stmt::Expr(expression, None) => expression.clone(),
                Stmt::Macro(statement) if statement.semi_token.is_none() => {
                    syn::Expr::Macro(syn::ExprMacro {
                        attrs: statement.attrs.clone(),
                        mac: statement.mac.clone(),
                    })
                }
                _ => {
                    return Err(syn::Error::new_spanned(
                        last,
                        "rest requires a final view! expression",
                    ));
                }
            };

            *last = Stmt::Expr(forward_rest(expression, rest, &context, &rake)?, None);
        }

        RenderContext(&context).visit_block_mut(&mut function.block);
        let statements = &function.block.stmts;

        quote! {
            let Self { #(#names,)* } = self;
            #(#statements)*
        }
    };

    let derive_props = if named_props {
        None
    } else {
        Some(quote!(#[derive(#rake::Props)]))
    };

    let delegate = if named_props && !stateful {
        let ty = &types[0];

        quote! {
            impl #impl_generics From<#ty> for #name #type_generics #where_clause {
                fn from(props: #ty) -> Self { Self { props } }
            }
            impl #impl_generics From<#name #type_generics> for #ty #where_clause {
                fn from(component: #name #type_generics) -> Self { component.props }
            }
            impl #impl_generics #name #type_generics #where_clause {
                #[doc(hidden)]
                pub fn into_props(self) -> #ty { self.props }
                #[doc(hidden)]
                pub fn builder_empty() -> <#ty as #rake::__private::PropsBuilder>::EmptyBuilder { <#ty as #rake::__private::PropsBuilder>::builder_empty() }
                #[doc = "Builds this component using its named props struct."]
                pub fn builder() -> <#ty as #rake::__private::PropsBuilder>::Builder { <#ty as #rake::__private::PropsBuilder>::builder() }
                #[doc = "Builds from an existing component's properties."]
                pub fn builder_from(base: Self) -> <#ty as #rake::__private::PropsBuilder>::FilledBuilder { <#ty as #rake::__private::PropsBuilder>::builder_from(base.props) }
            }
        }
    } else {
        quote!()
    };

    let derive_props = if stateful {
        Some(quote!(#[derive(#rake::Props)]))
    } else {
        derive_props
    };

    let (body, element_type, element, stretch_impl) = if stateful {
        (
            quote!(#rake::reactive::StretchComponent::render_stretched(self, window, cx, false)),
            quote!(<#rake::reactive::Stretched<Self> as #rake::gpui::IntoElement>::Element),
            quote!(#rake::gpui::IntoElement::into_element(#rake::reactive::Stretched::new(self, false))),
            quote!(
                impl #impl_generics #rake::reactive::StretchComponent for #name #type_generics #where_clause {
                    #[allow(unused_variables, reason = "Generated render arguments can be unused by the authored markup.")]
                    fn render_stretched(self, window: &mut #rake::gpui::Window, cx: &mut #rake::gpui::App, #stretched: bool) -> #rake::gpui::AnyElement {
                        #body
                    }
                }
            ),
        )
    } else {
        (
            body,
            quote!(#rake::gpui::ViewElement<Self>),
            quote!(#rake::gpui::ViewElement::new(self)),
            TokenStream::new(),
        )
    };

    Ok(quote! {
        #(#attrs)*
        #derive_props
        #clone
        #[doc = "Properties for a function component."]
        #vis struct #name #generics {
            #identity
            #(#fields,)*
        }
        #delegate
        #stretch_impl
        impl #impl_generics #rake::gpui::RenderOnce for #name #type_generics #where_clause {
            #[allow(unused_variables, reason = "Setup and render may use different props and GPUI context arguments.")]
            fn render(self, window: &mut #rake::gpui::Window, cx: &mut #rake::gpui::App) #output {
                #body
            }
        }
        impl #impl_generics #rake::gpui::IntoElement for #name #type_generics #where_clause {
            type Element = #element_type;
            fn into_element(self) -> Self::Element {
                #element
            }
        }
    })
}

fn is_setup(ty: &Type) -> bool {
    matches!(ty, Type::Reference(reference) if reference.mutability.is_some() && matches!(&*reference.elem, Type::Path(path) if path.path.segments.last().is_some_and(|segment| segment.ident == "Setup")))
}

struct RenderContext<'a>(&'a syn::Ident);

impl VisitMut for RenderContext<'_> {
    fn visit_macro_mut(&mut self, invocation: &mut syn::Macro) {
        if invocation
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "view")
            && matches!(invocation.tokens.clone().into_iter().next(),
                Some(proc_macro2::TokenTree::Punct(token)) if token.as_char() == '<')
        {
            let context = self.0;
            let markup = &invocation.tokens;

            invocation.tokens = quote!(#context => #markup);
        }
    }

    fn visit_expr_closure_mut(&mut self, _: &mut syn::ExprClosure) {}

    fn visit_item_mut(&mut self, _: &mut syn::Item) {}
}

fn forward_rest(
    expression: syn::Expr,
    rest: &syn::Ident,
    context: &syn::Ident,
    rake: &TokenStream,
) -> syn::Result<syn::Expr> {
    let syn::Expr::Macro(expression) = expression else {
        return Err(syn::Error::new_spanned(
            expression,
            "rest requires a final view! expression",
        ));
    };

    let mut view: rake_view_syntax::View = syn::parse2(expression.mac.tokens)?;

    view.use_reactive_context(context);
    view.forward_rest(rest)?;

    syn::parse2(view.expand_unified(rake)?)
}

fn portable_backend_param(function: &ItemFn) -> Option<syn::Ident> {
    let param = function.sig.generics.type_params().find(|param| {
        param.bounds.iter().any(|bound| {
            matches!(bound, syn::TypeParamBound::Trait(bound) if bound.path.segments.last().is_some_and(|segment| segment.ident == "Backend"))
        })
    })?;

    let param = param.ident.clone();

    let setup = function
        .sig
        .inputs
        .iter()
        .filter_map(|argument| match argument {
            FnArg::Typed(argument) => Some(argument),
            _ => None,
        })
        .find(|argument| is_setup(&argument.ty))?;

    if let Type::Reference(reference) = &*setup.ty
        && let Type::Path(path) = &*reference.elem
        && let Some(segment) = path.path.segments.last()
        && let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments
        && arguments.args.iter().any(|argument| matches!(argument, syn::GenericArgument::Type(Type::Path(path)) if path.path.is_ident(&param)))
    {
        return Some(param);
    }

    None
}

/// A component returning `B::View` for a `Backend` parameter means to be
/// portable; without `Setup<B>` it would lower as a GPUI component and report
/// unrelated errors.
fn reject_unparameterised_setup(function: &ItemFn) -> syn::Result<()> {
    let ReturnType::Type(_, output) = &function.sig.output else {
        return Ok(());
    };

    let returns_backend_view = function.sig.generics.type_params().any(|param| {
        param.bounds.iter().any(|bound| {
            matches!(bound, syn::TypeParamBound::Trait(bound) if bound.path.segments.last().is_some_and(|segment| segment.ident == "Backend"))
        }) && matches!(&**output, Type::Path(path)
            if path.path.segments.len() == 2
                && path.path.segments[0].ident == param.ident
                && path.path.segments[1].ident == "View")
    });

    if !returns_backend_view {
        return Ok(());
    }

    for argument in &function.sig.inputs {
        if let FnArg::Typed(argument) = argument
            && is_setup(&argument.ty)
        {
            return Err(syn::Error::new_spanned(
                &argument.ty,
                "a backend-generic component takes `cx: &mut rake::portable::Setup<B>`, with its backend parameter",
            ));
        }
    }

    Ok(())
}

/// Rejects the GPUI-only shapes a portable component cannot have, naming what
/// replaces each. Without this they surface as errors inside the expansion.
fn reject_gpui_signature(function: &ItemFn) -> syn::Result<()> {
    // `Backend<View = …>` may make the returned view an element.
    let constrained_view = function.sig.generics.type_params().any(|param| {
        param.bounds.iter().any(|bound| {
            matches!(bound, syn::TypeParamBound::Trait(bound)
            if bound.path.segments.last().is_some_and(|segment| {
                matches!(&segment.arguments, syn::PathArguments::AngleBracketed(_))
            }))
        })
    });

    if let ReturnType::Type(_, output) = &function.sig.output
        && !constrained_view
        && is_gpui_element_type(output)
    {
        return Err(syn::Error::new_spanned(
            output,
            "a portable component returns `B::View`; a GPUI element cannot be returned from backend-generic code",
        ));
    }

    for argument in &function.sig.inputs {
        let FnArg::Typed(argument) = argument else {
            continue;
        };

        // `AnyElement` is not `Clone`, so no portable property can hold it.
        if holds_any_element(&argument.ty) {
            return Err(syn::Error::new_spanned(
                &argument.ty,
                "`AnyElement` is a built GPUI element, which a portable component cannot hold; take markup as `children: rake::portable::Children<B>`, or keep this component GPUI-only",
            ));
        }
    }

    Ok(())
}

fn is_gpui_element_type(ty: &Type) -> bool {
    match ty {
        Type::ImplTrait(bounds) => bounds.bounds.iter().any(|bound| {
            matches!(bound, syn::TypeParamBound::Trait(bound) if bound.path.segments.last().is_some_and(|segment| segment.ident == "IntoElement"))
        }),
        _ => holds_any_element(ty),
    }
}

/// `AnyElement`, alone or in a `Vec` or `Option`.
fn holds_any_element(ty: &Type) -> bool {
    let Type::Path(path) = ty else {
        return false;
    };

    let Some(segment) = path.path.segments.last() else {
        return false;
    };

    if segment.ident == "AnyElement" {
        return true;
    }

    (segment.ident == "Vec" || segment.ident == "Option")
        && matches!(&segment.arguments, syn::PathArguments::AngleBracketed(arguments)
        if arguments.args.iter().any(|argument| {
            matches!(argument, syn::GenericArgument::Type(inner) if holds_any_element(inner))
        }))
}

fn expand_portable(mut function: ItemFn, param: &syn::Ident) -> syn::Result<TokenStream> {
    if function.sig.generics.params.len() != 1 {
        return Err(syn::Error::new_spanned(
            &function.sig.generics,
            "portable components support exactly one backend type parameter",
        ));
    }

    reject_gpui_signature(&function)?;

    let rake = crate::portable_facade()?;
    let name = function.sig.ident.clone();
    let vis = function.vis.clone();
    let attrs = function.attrs.clone();
    let generics = function.sig.generics.clone();
    let param_tokens = quote!(#param);

    let mut props = Vec::new();
    let mut setup_ident = None;
    let mut setup_ty = None;
    let mut children_ident = None;

    for (index, argument) in function.sig.inputs.iter().enumerate() {
        let FnArg::Typed(argument) = argument else {
            return Err(syn::Error::new_spanned(
                argument,
                "component methods are not supported",
            ));
        };

        let Pat::Ident(pattern) = &*argument.pat else {
            return Err(syn::Error::new_spanned(
                &argument.pat,
                "use a named component property",
            ));
        };

        let ident = pattern.ident.clone();
        let ty = (*argument.ty).clone();

        if is_setup(&ty) {
            if setup_ident.is_some() {
                return Err(syn::Error::new_spanned(
                    argument,
                    "a component accepts one Setup parameter",
                ));
            }

            if index + 1 != function.sig.inputs.len() {
                return Err(syn::Error::new_spanned(
                    argument,
                    "Setup must be the final component parameter",
                ));
            }

            setup_ident = Some(ident);
            setup_ty = Some(ty);

            continue;
        }

        for attr in &argument.attrs {
            if attr.path().is_ident("rest") {
                return Err(syn::Error::new_spanned(
                    attr,
                    "portable components do not support #[rest] properties",
                ));
            }

            if attr.path().is_ident("event") {
                return Err(syn::Error::new_spanned(
                    attr,
                    "portable components do not support #[event] properties; use a portable handler type",
                ));
            }

            if attr.path().is_ident("prop") {
                let tracked_attr = attr.meta.require_list().is_ok_and(|meta| {
                    meta.tokens
                        .to_string()
                        .split(',')
                        .any(|value| value.trim() == "track")
                });

                if !tracked_attr {
                    return Err(syn::Error::new_spanned(
                        attr,
                        "portable components support only #[prop(track)]",
                    ));
                }
            }
        }

        let tracked = argument.attrs.iter().any(|attr| {
            attr.path().is_ident("prop")
                && attr.meta.require_list().is_ok_and(|meta| {
                    meta.tokens
                        .to_string()
                        .split(',')
                        .any(|value| value.trim() == "track")
                })
        });

        if is_children_type(&ty) {
            if children_ident.is_some() {
                return Err(syn::Error::new_spanned(
                    argument,
                    "a portable component accepts at most one Children property",
                ));
            }

            if tracked {
                return Err(syn::Error::new_spanned(
                    argument,
                    "children cannot be a tracked property",
                ));
            }

            children_ident = Some(ident.clone());
        }

        props.push((ident, ty, tracked));
    }

    let setup_ident = setup_ident
        .clone()
        .unwrap_or_else(|| syn::Ident::new("cx", name.span()));

    let setup_ty = setup_ty
        .clone()
        .unwrap_or_else(|| parse_quote!(&mut #rake::portable::Setup<#param>));

    let tail = match function.block.stmts.pop() {
        Some(Stmt::Expr(tail, None)) => tail,
        Some(Stmt::Macro(statement)) if statement.semi_token.is_none() => {
            syn::Expr::Macro(syn::ExprMacro {
                attrs: statement.attrs,
                mac: statement.mac,
            })
        }
        _ => {
            return Err(syn::Error::new_spanned(
                &function.block,
                "the final expression must be the component view",
            ));
        }
    };

    let setup = &function.block.stmts;

    // The view! tail is expanded against the component's backend parameter.
    // `{children}` inside it splices the received Children<B> collection.
    let (tail, build_param) = match tail {
        syn::Expr::Macro(expression)
            if expression
                .mac
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "view") =>
        {
            let view: rake_view_syntax::View = syn::parse2(expression.mac.tokens.clone())?;

            if view.has_explicit_zgx_backend() || view.has_explicit_gpui_backend() {
                return Err(syn::Error::new_spanned(
                    &expression.mac,
                    "backend selectors cannot be used inside a portable component; the component's backend parameter selects the backend",
                ));
            }

            let build_param = view
                .root()
                .reactive_context()
                .cloned()
                .unwrap_or_else(|| syn::Ident::new("cx", name.span()));

            let children = children_ident.as_ref();
            let expanded = view.expand_portable_with(&rake, &param_tokens, children)?;

            (syn::parse2::<syn::Expr>(expanded)?, build_param)
        }
        other => {
            let build_param = setup_ident.clone();

            (other, build_param)
        }
    };

    let output = function.sig.output.clone();

    // Props struct: every non-children parameter becomes a public field.
    // Children travel separately through `new_with_children` so childless
    // tags never name a field the component does not declare.
    let field_props: Vec<_> = props
        .iter()
        .filter(|(ident, _, _)| Some(ident) != children_ident.as_ref())
        .collect();

    let prop_names: Vec<_> = field_props.iter().map(|(ident, _, _)| ident).collect();
    let prop_types: Vec<_> = field_props.iter().map(|(_, ty, _)| ty).collect();

    let tracked_names: Vec<_> = field_props
        .iter()
        .filter(|(_, _, tracked)| *tracked)
        .map(|(ident, _, _)| ident)
        .collect();

    let tracked_types: Vec<_> = field_props
        .iter()
        .filter(|(_, _, tracked)| *tracked)
        .map(|(_, ty, _)| ty)
        .collect();

    let render_names: Vec<_> = field_props
        .iter()
        .filter(|(_, _, tracked)| !*tracked)
        .map(|(ident, _, _)| ident)
        .collect();

    let props_name = format_ident!("{}Props", name);
    let instance_name = format_ident!("__{}Instance", name, span = proc_macro2::Span::mixed_site());

    let (struct_impl_generics, struct_ty_generics, struct_where_clause) = generics.split_for_impl();

    let mut implementation = generics.clone();

    {
        let where_clause = implementation.make_where_clause();

        for ty in &tracked_types {
            where_clause.predicates.push(parse_quote!(#ty: PartialEq));
        }

        for (_, ty, _) in &field_props {
            where_clause
                .predicates
                .push(parse_quote!(#ty: Clone + 'static));
        }
    }

    let (impl_generics, _, where_clause) = implementation.split_for_impl();

    let new_with_children = children_ident.as_ref().map(|_| {
        quote! {
            /// Creates the component with properties and children.
            pub fn new_with_children(
                props: #props_name,
                children: #rake::portable::Children<#param>,
            ) -> Self {
                Self {
                    props,
                    children: ::core::option::Option::Some(children),
                    __use_view_gpui_setup_for_portable_components: ::core::marker::PhantomData,
                }
            }
        }
    });

    let tracked_storage: Vec<_> = tracked_names
        .iter()
        .map(|name| format_ident!("__rake_tracked_{name}"))
        .collect();

    let tracked_updaters: Vec<_> = tracked_names
        .iter()
        .map(|name| format_ident!("__rake_updater_{name}"))
        .collect();

    // Only a component with a `Children` property keeps a cell for them.
    let children_field = children_ident.as_ref().map(|_| {
        quote!(children: ::std::rc::Rc<::core::cell::RefCell<::core::option::Option<#rake::portable::Children<#param>>>>,)
    });

    let children_clone = children_ident
        .as_ref()
        .map(|_| quote!(children: ::core::clone::Clone::clone(&self.children),));

    let children_update = match children_ident {
        Some(_) => quote!(*self.children.borrow_mut() = children;),
        None => quote!(let _ = children;),
    };

    let children_cell = match children_ident {
        Some(_) => quote! {
            let __rake_children_cell = ::std::rc::Rc::new(::core::cell::RefCell::new(children));
        },
        None => quote!(let _ = children;),
    };

    let children_value = children_ident
        .as_ref()
        .map(|_| quote!(children: ::core::clone::Clone::clone(&__rake_children_cell),));

    let children_capture = children_ident
        .as_ref()
        .map(|_| quote!(let __rake_children = ::core::clone::Clone::clone(&__rake_children_cell);));

    let children_prelude = children_ident
        .as_ref()
        .map(|ident| quote!(let #ident = __rake_children.borrow_mut().take().unwrap_or_default();));

    let render_bindings = render_names
        .iter()
        .map(|name| quote!(let #name = ::core::clone::Clone::clone(&__rake_props.borrow().#name);));

    let tracked_setup = tracked_names
        .iter()
        .zip(&tracked_storage)
        .map(|(name, storage)| {
            quote! {
                let #storage = #setup_ident.signal(#name);
                let #name = #setup_ident.memo(move |cx| #storage.get(cx));
            }
        });

    let tracked_updater_defs = tracked_names
        .iter()
        .zip(&tracked_storage)
        .zip(&tracked_updaters)
        .map(|((name, storage), updater)| {
            quote! {
                let #updater = move |cx: &#rake::portable::Cx, props: &#props_name| {
                    let __rake_next = ::core::clone::Clone::clone(&props.#name);

                    if #storage.get(cx) != __rake_next {
                        #storage.set(cx, __rake_next);
                    }
                };
            }
        });

    let tracked_updater_values = tracked_updaters
        .iter()
        .map(|updater| quote!(::std::rc::Rc::new(#updater)));

    Ok(quote! {
        #(#attrs)*
        /// Properties for a portable function component.
        #vis struct #name #struct_impl_generics #struct_where_clause {
            props: #props_name,
            children: ::core::option::Option<#rake::portable::Children<#param>>,
            // Rust names this field when a concrete `view!` builds the
            // component, which makes the name the diagnostic.
            __use_view_gpui_setup_for_portable_components: ::core::marker::PhantomData<fn() -> #param>,
        }

        /// Properties for a portable function component.
        // Authored parameters cannot carry doc comments through the macro.
        #[allow(missing_docs)]
        #vis struct #props_name {
            #(pub #prop_names: #prop_types,)*
        }

        impl ::core::clone::Clone for #props_name {
            fn clone(&self) -> Self {
                Self {
                    #(#prop_names: ::core::clone::Clone::clone(&self.#prop_names),)*
                }
            }
        }

        #[doc(hidden)]
        struct #instance_name #struct_impl_generics #struct_where_clause {
            props: ::std::rc::Rc<::core::cell::RefCell<#props_name>>,
            #children_field
            tracked: ::std::vec::Vec<::std::rc::Rc<dyn ::core::ops::Fn(&#rake::portable::Cx, &#props_name)>>,
            build: ::std::rc::Rc<::core::cell::RefCell<::std::boxed::Box<dyn ::core::ops::FnMut(&mut #rake::portable::Setup<#param>) -> <#param as #rake::portable::Backend>::View>>>,
        }

        impl #struct_impl_generics ::core::clone::Clone for #instance_name #struct_ty_generics #struct_where_clause {
            fn clone(&self) -> Self {
                Self {
                    props: ::core::clone::Clone::clone(&self.props),
                    #children_clone
                    tracked: ::core::clone::Clone::clone(&self.tracked),
                    build: ::core::clone::Clone::clone(&self.build),
                }
            }
        }

        impl #struct_impl_generics #instance_name #struct_ty_generics #struct_where_clause {
            fn update(
                &self,
                cx: &mut #rake::portable::Cx,
                props: #props_name,
                children: ::core::option::Option<#rake::portable::Children<#param>>,
            ) {
                for update in &self.tracked {
                    update(cx, &props);
                }

                *self.props.borrow_mut() = props;
                #children_update
            }
        }

        impl #impl_generics #name #struct_ty_generics #where_clause {
            /// Creates the component with its properties.
            pub fn new(props: #props_name) -> Self {
                Self {
                    props,
                    children: ::core::option::Option::None,
                    __use_view_gpui_setup_for_portable_components: ::core::marker::PhantomData,
                }
            }

            #new_with_children

            /// Runs setup once for this owner and returns the backend view.
            ///
            /// Every call scopes the instance under a child owner keyed by the
            /// callsite and its per-pass occurrence, so direct calls outside
            /// `view!` markup get the same owner isolation as lowered component
            /// tags. Repeated calls from a stable call order reuse the owner;
            /// conditional or looping call sites should use [`Setup::scope`].
            #[track_caller]
            #[allow(unused_variables, reason = "Setup statements and the view tail may use different properties.")]
            pub fn instantiate(self, #setup_ident: #setup_ty) #output {
                let __rake_caller = ::std::panic::Location::caller();
                let __rake_location = #rake::portable::SourceLocation::new(
                    __rake_caller.file(),
                    __rake_caller.line(),
                    __rake_caller.column(),
                );
                let __rake_occurrence = #setup_ident.occurrence(&__rake_location);

                #setup_ident.scope_instance(
                    (
                        "rake::portable::component",
                        ::core::stringify!(#name),
                        __rake_location,
                        __rake_occurrence,
                    ),
                    move |#setup_ident| {
                let #name { props, children, .. } = self;

                if let ::core::option::Option::Some(__instance) =
                    #setup_ident.cx().owner_context::<#instance_name #struct_ty_generics>()
                {
                    __instance.update(#setup_ident.cx(), props, children);

                    return <#param as #rake::portable::Backend>::root(#setup_ident, {
                        let __instance = ::core::clone::Clone::clone(&__instance);

                        move |#build_param| {
                            let mut __build = __instance.build.borrow_mut();

                            (**__build)(#build_param)
                        }
                    });
                }

                let __rake_props_snapshot = ::std::rc::Rc::new(::core::cell::RefCell::new(
                    ::core::clone::Clone::clone(&props),
                ));
                #children_cell

                let #props_name { #(#prop_names,)* .. } = props;

                #(#tracked_setup)*

                #(#setup)*

                #(#tracked_updater_defs)*

                let __instance = #instance_name {
                    props: ::core::clone::Clone::clone(&__rake_props_snapshot),
                    #children_value
                    tracked: ::std::vec![#(#tracked_updater_values),*],
                    build: ::std::rc::Rc::new(::core::cell::RefCell::new(::std::boxed::Box::new({
                        let __rake_props = ::core::clone::Clone::clone(&__rake_props_snapshot);
                        #children_capture

                        move |#build_param: &mut #rake::portable::Setup<#param>| -> <#param as #rake::portable::Backend>::View {
                            #(#render_bindings)*
                            #children_prelude
                            #tail
                        }
                    }))),
                };

                #setup_ident.cx().provide(::core::clone::Clone::clone(&__instance));

                <#param as #rake::portable::Backend>::root(#setup_ident, {
                    let __instance = __instance;

                    move |#build_param| {
                        let mut __build = __instance.build.borrow_mut();

                        (**__build)(#build_param)
                    }
                })
                    },
                )
            }
        }
    })
}

/// Whether the parameter type is the portable `Children<B>` collection.
fn is_children_type(ty: &Type) -> bool {
    matches!(ty, Type::Path(path)
        if path.path.segments.last().is_some_and(|segment| segment.ident == "Children"))
}
