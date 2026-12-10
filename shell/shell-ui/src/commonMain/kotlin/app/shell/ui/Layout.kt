package app.shell.ui

/**
 * Width classes (section 5.2). App-owned so the Material 3 Adaptive library,
 * still alpha, stays behind this interface (UI-001).
 */
public enum class WidthClass(public val minDp: Int) {
    Compact(0),
    Medium(600),
    Expanded(840),
    Large(1200),
    ExtraLarge(1600),
    ;

    public companion object {
        public fun of(widthDp: Float): WidthClass = entries.last { widthDp >= it.minDp }
    }
}

public enum class Pane { Files, Editor, Agent, Side }

public enum class Navigation { BottomBar, Rail }

/**
 * Which panes show at once and how the user navigates (UI-010). Height only
 * decides whether a bottom panel can dock.
 */
public data class PaneLayout(
    val widthClass: WidthClass,
    val panes: List<Pane>,
    val navigation: Navigation,
    val bottomPanel: Boolean,
    /** Expanded: the third pane can be toggled. */
    val collapsibleThird: Boolean,
)

public fun layoutFor(widthDp: Float, heightDp: Float, focus: Pane = Pane.Agent): PaneLayout {
    val wc = WidthClass.of(widthDp)
    val tall = heightDp >= 600f
    return when (wc) {
        WidthClass.Compact -> PaneLayout(wc, listOf(if (focus == Pane.Side) Pane.Agent else focus), Navigation.BottomBar, false, false)
        WidthClass.Medium -> PaneLayout(
            wc,
            if (focus == Pane.Files) listOf(Pane.Files, Pane.Editor) else listOf(Pane.Editor, Pane.Agent),
            Navigation.Rail,
            false,
            false,
        )
        WidthClass.Expanded -> PaneLayout(wc, listOf(Pane.Files, Pane.Editor, Pane.Agent), Navigation.Rail, false, true)
        WidthClass.Large -> PaneLayout(wc, listOf(Pane.Files, Pane.Editor, Pane.Agent), Navigation.Rail, tall, false)
        WidthClass.ExtraLarge -> PaneLayout(wc, listOf(Pane.Files, Pane.Editor, Pane.Agent, Pane.Side), Navigation.Rail, tall, false)
    }
}
