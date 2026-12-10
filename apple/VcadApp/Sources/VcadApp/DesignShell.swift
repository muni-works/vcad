import SwiftUI

// The Design workspace's panels: the model navigator (left rail), the
// modelling tools strip, the breadcrumb, and the viewport tools. All of them
// share the one surface, one width, and one header from Theme.swift.

/// The left rail: the document's feature tree.
struct DesignModelNavigator: View {
    @Bindable var model: EditorModel
    var body: some View {
        VStack(alignment: .leading, spacing: Theme.Space.m) {
            PanelHeader(title: "Model", onClose: { model.showsTree = false })
            Divider()
            ScrollViewReader { proxy in
                ScrollView {
                    FeatureTreeView(model: model, embedded: true)
                }.frame(maxHeight: 330).fixedSize(horizontal: false, vertical: true)
                    .onChange(of: model.selectedFeatureID) { _, id in
                        if let id { withAnimation(Motion.snappy) { proxy.scrollTo(id, anchor: .center) } }
                    }
            }
            Divider()
            HStack {
                Text(counted(model.usesDocumentTree ? model.featureNodes.count : model.features.count, "feature"))
                Spacer(minLength: 0)
                if model.hasHiddenParts {
                    Button("Show All") { model.showAllParts() }
                        .buttonStyle(.plain).foregroundStyle(Color.accentColor)
                        .help("Show all hidden parts")
                }
            }
            .font(.caption).foregroundStyle(.secondary)
        }.padding(Theme.Space.l).frame(width: Theme.Width.navigator).panelSurface()
    }
}

/// The modelling tool dock, floating at the bottom of the viewport: the
/// palette's tabs on top, the active tab's tools as icon buttons below
/// (the Borland component palette, reworked as Liquid Glass).
struct DesignModelingTools: View {
    @Bindable var model: EditorModel
    @State private var hovered: Tool.ID?

    var body: some View {
        VStack(spacing: 6) {
            HStack(spacing: 2) {
                ForEach(model.availableTabs) { tab in tabButton(tab) }
            }
            .padding(3)
            .background(.quaternary.opacity(0.5), in: Capsule(style: .continuous))
            HStack(spacing: 4) {
                ForEach(model.tools(for: model.toolTab)) { tool in toolButton(tool) }
                Divider().frame(height: 20).padding(.horizontal, 4)
                Button { model.undo() } label: { iconLabel("arrow.uturn.backward") }
                    .disabled(!model.canUndo)
                    .help(model.undoActionName.map { "Undo \($0)" } ?? "Undo").accessibilityLabel("Undo")
                Button { model.redo() } label: { iconLabel("arrow.uturn.forward") }
                    .disabled(!model.canRedo)
                    .help(model.redoActionName.map { "Redo \($0)" } ?? "Redo").accessibilityLabel("Redo")
            }
            .id(model.toolTab)
            .transition(.opacity)
            Text(hint).font(.caption).foregroundStyle(model.armedShape == nil ? AnyShapeStyle(.secondary) : AnyShapeStyle(Color.accentColor))
                .lineLimit(1).frame(height: 14)
        }
        .buttonStyle(.plain)
        .padding(.horizontal, 12).padding(.top, 8).padding(.bottom, 6)
        .panelSurface()
        .animation(Motion.snappy, value: model.toolTab)
        .disabled(model.cnc.machine.active)
        .onChange(of: model.source) { _, _ in if !model.availableTabs.contains(model.toolTab) { model.toolTab = .create } }
        .sheet(item: $model.activeFeatureOp) { op in FeatureOpSheet(model: model, op: op) }
        .sheet(isPresented: $model.showsCommandPalette) { CommandPaletteSheet(model: model) }
        .sheet(isPresented: $model.showsParameterTable) { ParameterTableSheet(model: model) }
        .background {
            Button("") { model.disarm() }.keyboardShortcut(.cancelAction)
                .frame(width: 0, height: 0).opacity(0).accessibilityHidden(true)
                .disabled(model.armedShape == nil)
        }
    }

    /// The line under the tools: what the armed tool wants, else what the
    /// hovered tool does, else what this tab is for.
    private var hint: String {
        if let armed = model.armedShape { return "Click in the scene to place \(armed.label) · Esc to cancel" }
        if let id = hovered, let t = model.tools(for: model.toolTab).first(where: { $0.id == id }) {
            return t.enabled || t.hint.isEmpty ? t.label : "\(t.label) — \(t.hint)"
        }
        return model.toolTab.paletteHint
    }

    private func iconLabel(_ symbol: String) -> some View {
        Image(systemName: symbol).font(.system(size: 15, weight: .medium))
            .frame(width: 34, height: 30).contentShape(Rectangle())
            .foregroundStyle(.secondary)
    }

    @ViewBuilder private func tabButton(_ tab: ToolTab) -> some View {
        let active = model.toolTab == tab
        Button { model.toolTab = tab } label: {
            Text(tab.label).font(.callout.weight(active ? .medium : .regular))
                .padding(.horizontal, 12).padding(.vertical, 4)
                .background(active ? AnyShapeStyle(.background.opacity(0.55)) : AnyShapeStyle(.clear),
                            in: Capsule(style: .continuous))
                .foregroundStyle(active ? AnyShapeStyle(.primary) : AnyShapeStyle(.secondary))
                .contentShape(Capsule())
        }
        .help(tab.paletteHint)
    }

    @ViewBuilder private func toolButton(_ tool: Tool) -> some View {
        Button { if tool.enabled { tool.action() } } label: {
            Image(systemName: tool.symbol).font(.system(size: 16, weight: .medium))
                .frame(width: 38, height: 32)
                .background(tool.isActive ? AnyShapeStyle(Color.accentColor.opacity(0.28)) : AnyShapeStyle(.clear),
                            in: Capsule(style: .continuous))
                .foregroundStyle(tool.isActive ? AnyShapeStyle(Color.accentColor) : AnyShapeStyle(.primary))
                .contentShape(Capsule())
        }
        .opacity(tool.enabled ? 1 : 0.32)
        .disabled(!tool.enabled)
        .onHover { inside in hovered = inside ? tool.id : (hovered == tool.id ? nil : hovered) }
        .help(tool.enabled || tool.hint.isEmpty ? tool.label : "\(tool.label) — \(tool.hint)")
        .accessibilityLabel(tool.label)
    }
}

/// Document › selected feature, floating at the top of the viewport.
struct DesignBreadcrumb: View {
    @Bindable var model: EditorModel
    var body: some View {
        HStack(spacing: Theme.Space.s) {
            Text(model.source.label).lineLimit(1).truncationMode(.middle)
            if let title = selectedTitle {
                Image(systemName: "chevron.right").font(.caption2)
                Text(title).foregroundStyle(.primary).lineLimit(1)
            }
        }.font(.caption).foregroundStyle(.secondary)
            .padding(.horizontal, Theme.Space.m).padding(.vertical, 7).pillSurface()
            .frame(maxWidth: 260).allowsHitTesting(false)
            .accessibilityElement(children: .combine)
    }
    private var selectedTitle: String? {
        model.selectedFeatureNode?.name ?? model.features.first { $0.id == model.selectedFeatureID }?.name
    }
}

/// Camera and display controls, bottom-right of the viewport.
struct DesignViewportTools: View {
    @Bindable var model: EditorModel
    var body: some View {
        HStack(spacing: Theme.Space.m) {
            Menu("View") {
                Button("Isometric") { model.animateCamera(to: .isometric) }
                Button("Front") { model.animateCamera(to: .front) }
                Button("Right") { model.animateCamera(to: .right) }
                Button("Top") { model.animateCamera(to: .top) }
                Divider()
                Button("Frame All") { model.resetCamera(animated: true) }
                Button("Frame Selection") { ReleaseWindowController.shared.frameSelection() }
                    .disabled(!model.hasSelection)
                Divider()
                Toggle("Zebra Analysis", isOn: $model.zebraMode)
                Button("Show All Parts") { model.showAllParts() }.disabled(!model.hasHiddenParts)
            }.menuStyle(.borderlessButton).fixedSize()
            Button { model.resetCamera(animated: true) } label: { Image(systemName: "viewfinder") }
                .buttonStyle(.borderless).help("Frame all (⌘0)").accessibilityLabel("Frame all")
            Text("mm").font(.caption).foregroundStyle(.secondary).help("Units: millimetres")
        }.padding(10).pillSurface()
    }
}
