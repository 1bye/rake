//! Area 6: style and layout golden cases in the portable subset.

use rake::portable::{Backend, Color, Setup, ThemeColor};

use crate::{Harness, HarnessExt, Outcome, Painted, ensure, ensure_eq};

fn close(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() <= 1.
}

fn only<H: Harness>(h: &mut H, role: ThemeColor) -> Result<Painted, String> {
    let boxes = h.marked(role);

    match boxes.as_slice() {
        [painted] => Ok(*painted),
        _ => Err(format!(
            "expected one {} box, painted {boxes:?}",
            role.name()
        )),
    }
}

fn spaced<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col p-4 gap-2 items-start bg-surface-raised w-[300px]">
            <div class="bg-accent w-20 h-10"></div>
            <div class="bg-danger w-1/2 h-[24px]"></div>
            <div class="bg-focus size-6 m-2"></div>
            <div class="bg-ink-muted min-w-[50px] max-w-[60px] w-[200px] h-6"></div>
        </div>
    }
}

pub fn spacing_and_sizing_lay_out<H: Harness>(h: &mut H) -> Outcome {
    h.mount(spaced::<H::Backend>);

    let outer = only(h, ThemeColor::SurfaceRaised)?;
    let first = only(h, ThemeColor::Accent)?;
    let second = only(h, ThemeColor::Danger)?;
    let third = only(h, ThemeColor::Focus)?;
    let fourth = only(h, ThemeColor::InkMuted)?;

    ensure!(close(outer.width, 300.), "arbitrary width: {outer:?}");
    ensure!(
        close(first.x - outer.x, 16.) && close(first.y - outer.y, 16.),
        "p-4 is 16px: {outer:?} {first:?}"
    );
    ensure!(
        close(first.width, 80.) && close(first.height, 40.),
        "w-20 h-10 is 80x40: {first:?}"
    );
    ensure!(
        close(second.y - first.y - first.height, 8.),
        "gap-2 is 8px: {first:?} {second:?}"
    );
    ensure!(
        close(second.width, 134.) && close(second.height, 24.),
        "w-1/2 is half the padded width: {second:?}"
    );
    ensure!(
        close(third.x - outer.x, 24.)
            && close(third.y - second.y - second.height, 16.)
            && close(third.width, 24.)
            && close(third.height, 24.),
        "m-2 and size-6: {second:?} {third:?}"
    );
    ensure!(
        close(fourth.width, 60.),
        "max-w clamps the width: {fourth:?}"
    );

    Ok(())
}

fn aligned<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col items-start">
            <div class="flex flex-row gap-4 items-center h-[60px]">
                <div class="bg-accent w-10 h-10"></div>
                <div class="bg-danger w-10 h-6"></div>
            </div>
            <div class="flex flex-row justify-between w-[200px]">
                <div class="bg-focus w-10 h-6"></div>
                <div class="bg-ink-muted w-10 h-6"></div>
            </div>
            <div class="flex flex-row w-[200px]">
                <div class="bg-surface-raised flex-1 h-6"></div>
                <div class="bg-line w-10 h-6"></div>
            </div>
        </div>
    }
}

pub fn flex_direction_and_alignment_lay_out<H: Harness>(h: &mut H) -> Outcome {
    h.mount(aligned::<H::Backend>);

    let first = only(h, ThemeColor::Accent)?;
    let second = only(h, ThemeColor::Danger)?;
    let left = only(h, ThemeColor::Focus)?;
    let right = only(h, ThemeColor::InkMuted)?;
    let flexible = only(h, ThemeColor::SurfaceRaised)?;
    let fixed = only(h, ThemeColor::Line)?;

    ensure!(
        close(second.x - first.x, 56.),
        "flex-row gap-4: {first:?} {second:?}"
    );
    ensure!(
        close(second.y - first.y, 8.),
        "items-center: {first:?} {second:?}"
    );
    ensure!(
        close(right.x - left.x, 160.),
        "justify-between: {left:?} {right:?}"
    );
    ensure!(
        close(flexible.width, 160.) && close(fixed.x - flexible.x, 160.),
        "flex-1 takes the remaining width: {flexible:?} {fixed:?}"
    );

    Ok(())
}

fn painted<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="flex flex-col items-start gap-2">
            <div class="bg-accent border-2 border-danger rounded-[6px] w-20 h-10"></div>
            // rake-lint: allow(hardcoded-color) The case checks arbitrary colour utilities.
            <div class="bg-[#123456] w-20 h-10"></div>
            <div class="bg-focus rounded-control w-20 h-10"></div>
        </div>
    }
}

pub fn background_border_and_radius_paint<H: Harness>(h: &mut H) -> Outcome {
    h.mount(painted::<H::Backend>);

    let themed = only(h, ThemeColor::Accent)?;
    let theme = rake_theme::Theme::light();

    ensure!(close(themed.radius, 6.), "rounded-[6px]: {themed:?}");
    ensure!(close(themed.border_width, 2.), "border-2: {themed:?}");
    ensure_eq!(
        themed.border_color,
        Some(theme.color(ThemeColor::Danger)),
        "themed border colour"
    );
    ensure_eq!(
        h.boxes(Color::rgb(0x12, 0x34, 0x56)).len(),
        1,
        "arbitrary background colour"
    );

    let control = only(h, ThemeColor::Focus)?;

    ensure!(
        close(
            control.radius,
            theme.radius(rake::portable::ThemeRadius::Control)
        ),
        "rounded-control: {control:?}"
    );

    Ok(())
}

fn themed<B: Backend>(cx: &mut Setup<B>) -> B::View {
    rake::view! { portable cx =>
        <div class="bg-surface-raised w-20 h-10"></div>
    }
}

pub fn theme_replacement_repaints<H: Harness>(h: &mut H) -> Outcome {
    let light = rake_theme::Theme::light().color(ThemeColor::SurfaceRaised);
    let dark = rake_theme::Theme::dark().color(ThemeColor::SurfaceRaised);

    h.install_theme(false);
    h.mount(themed::<H::Backend>);
    ensure_eq!(h.boxes(light).len(), 1, "light theme paints");

    for (is_dark, expected, gone) in [(true, dark, light), (false, light, dark)] {
        h.set_theme(is_dark);
        h.settle();
        ensure!(
            h.boxes(expected).len() == 1 && h.boxes(gone).is_empty(),
            "theme replacement did not repaint (dark: {is_dark})"
        );
    }

    Ok(())
}
