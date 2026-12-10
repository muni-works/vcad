import SwiftUI
import AppKit
import UniformTypeIdentifiers

typealias ECObject = [String: Any]
func ecRows(_ value: Any?) -> [ECObject] { value as? [ECObject] ?? [] }
func ecNumber(_ value: Any?, _ fallback: Double = 0) -> Double { (value as? NSNumber)?.doubleValue ?? fallback }
func ecPoint(_ value: Any?) -> CGPoint {
    let p = value as? ECObject ?? [:]
    return CGPoint(x: ecNumber(p["x"]), y: ecNumber(p["y"]))
}
func ecJSON(_ point: CGPoint) -> ECObject { ["x": point.x, "y": point.y] }

enum ElectronicsView: String, CaseIterable { case schematic = "Schematic", board = "Board", spatial = "3D" }
enum ElectronicsTool: String, CaseIterable { case select = "Select", place = "Place", wire = "Connect", route = "Route", via = "Via" }

@MainActor @Observable
final class ElectronicsWorkspace {
    var view: ElectronicsView = .board { didSet { routeStart = nil; pendingPin = nil; tool = .select } }
    var tool: ElectronicsTool = .select { didSet { routeStart = nil; pendingPin = nil } }
    var boardID: String?
    var selectedRef: String?
    var selectedTrace: Int?
    var selectedVia: Int?
    var componentKind = "Resistor" { didSet { if componentKind != oldValue { libraryPick = nil } } }
    /// KiCad library search (Place inspector). `libraryPick` is a "Lib:Name"
    /// footprint id; when set it wins over the quick-pick starter.
    var libraryQuery = ""
    var libraryResults: [ECObject] = []
    var libraryTotal = 0
    var libraryError: String?
    var libraryPick: String?
    /// Optional KiCad symbol ("Lib:Symbol") for the schematic pins.
    var librarySymbol = ""
    private var librarySearchTask: Task<Void, Never>?
    var activeLayer = "FCu"
    var activeNet = ""
    var traceWidth = 0.25
    var grid = 1.0
    var snap = true
    var zoom = 1.0
    var routeStart: CGPoint?
    var pendingPin: String?
    var message: String?
    var issues: [String] = []
    var checking = false
    let kinds = ["Resistor", "Capacitor", "Voltage source", "Connector"]
    /// Kernel-backed tools (DRC, routing, fab, enclosure, simulation).
    let tools = ElectronicsTools()

    func boards(_ model: EditorModel) -> [String] {
        _ = model.undoStack.count; _ = model.redoStack.count; _ = model.documentDirty
        let nodes = model.documentJSON?["nodes"] as? ECObject ?? [:]
        return nodes.keys.filter { ((nodes[$0] as? ECObject)?["op"] as? ECObject)?["type"] as? String == "PcbBoard" }.sorted()
    }
    func board(_ model: EditorModel) -> ECObject {
        let ids = boards(model)
        let id = ids.contains(boardID ?? "") ? boardID : ids.first
        if let id, let node = (model.documentJSON?["nodes"] as? ECObject)?[id] as? ECObject,
           let op = node["op"] as? ECObject, let board = op["board"] as? ECObject { return board }
        return model.documentJSON?["pcb"] as? ECObject ?? [:]
    }
    func schematic(_ model: EditorModel) -> ECObject {
        _ = model.undoStack.count; _ = model.redoStack.count
        return model.documentJSON?["schematic"] as? ECObject ?? [:]
    }
    func mutateBoard(_ model: EditorModel, _ mutate: (inout ECObject) -> Void) {
        let ids = boards(model), chosen = ids.contains(boardID ?? "") ? boardID : ids.first
        model.editElectronics { doc in
            if let chosen {
                var nodes = doc["nodes"] as? ECObject ?? [:], node = nodes[chosen] as? ECObject ?? [:]
                var op = node["op"] as? ECObject ?? [:], b = op["board"] as? ECObject ?? [:]
                mutate(&b); op["board"] = b; node["op"] = op; nodes[chosen] = node; doc["nodes"] = nodes
            } else {
                var b = doc["pcb"] as? ECObject ?? [:]; mutate(&b); doc["pcb"] = b
            }
        }
        issues = []; message = nil
    }
    func createBoard(_ model: EditorModel) {
        guard board(model).isEmpty else { return }
        guard model.source.isSandbox || model.documentJSON != nil else { message = "Open an editable vcad document before adding electronics."; return }
        model.editElectronics { doc in
            var nodes = doc["nodes"] as? ECObject ?? [:]
            let id = String((nodes.keys.compactMap(Int.init).max() ?? -1) + 1)
            nodes[id] = ["id": Int(id)!, "name": "Circuit board", "op": ["type": "PcbBoard", "board": Self.emptyBoard]]
            doc["nodes"] = nodes
            var roots = ecRows(doc["roots"]); roots.append(["root": Int(id)!, "material": "default"]); doc["roots"] = roots
            if doc["schematic"] == nil { doc["schematic"] = ["components": [ECObject](), "wires": [ECObject](), "junctions": [ECObject](), "labels": [ECObject](), "nets": [String: [String]]()] }
            boardID = id
        }
    }
    static var emptyBoard: ECObject {
        ["outline": ["vertices": [["x": 0, "y": 0], ["x": 80, "y": 0], ["x": 80, "y": 50], ["x": 0, "y": 50]], "thickness": 1.6],
         "stackup": ["layers": [["layer": "FCu", "copperThickness": 0.035, "dielectricThickness": 1.53], ["layer": "BCu", "copperThickness": 0.035]]],
         "nets": [ECObject](), "footprints": [ECObject](), "traces": [ECObject](), "vias": [ECObject](), "zones": [ECObject](),
         "rules": ["defaultRules": ["name": "Default", "traceWidth": 0.25, "clearance": 0.2, "viaDiameter": 0.6, "viaDrill": 0.3], "edgeClearance": 0.5, "holeToHole": 0.25, "minAnnularRing": 0.15, "minDrill": 0.3]]
    }
    func snapped(_ p: CGPoint) -> CGPoint {
        guard snap, grid.isFinite, grid > 0 else { return p }
        return CGPoint(x: (p.x / grid).rounded() * grid, y: (p.y / grid).rounded() * grid)
    }
    /// What a click on the canvas will place, for the status line.
    var placeLabel: String { libraryPick ?? componentKind.lowercased() }

    /// Debounced, off-main search of the KiCad footprint index.
    func searchLibrary() {
        librarySearchTask?.cancel()
        let query = libraryQuery.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { libraryResults = []; libraryTotal = 0; libraryError = nil; return }
        librarySearchTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(150))
            guard !Task.isCancelled else { return }
            // JSON bytes cross the actor boundary (dictionaries aren't Sendable).
            let result = await Task.detached { () -> Result<Data, PcbFFI.Failure> in
                do { return .success(try JSONSerialization.data(withJSONObject: try PcbFFI.footprintSearch(query, limit: 60))) }
                catch { return .failure(PcbFFI.Failure(message: "\(error)")) }
            }.value
            guard !Task.isCancelled, let self else { return }
            switch result {
            case .success(let data):
                let obj = (try? JSONSerialization.jsonObject(with: data)) as? ECObject ?? [:]
                self.libraryResults = ecRows(obj["results"]); self.libraryTotal = Int(ecNumber(obj["total"])); self.libraryError = nil
            case .failure(let error):
                self.libraryResults = []; self.libraryTotal = 0; self.libraryError = error.message
            }
        }
    }

    /// Reference prefix for a KiCad footprint id, by library family.
    static func refPrefix(forFootprint id: String) -> String {
        let lib = (id.split(separator: ":").first.map(String.init) ?? id).lowercased()
        let table: [(String, String)] = [
            ("resistor", "R"), ("capacitor", "C"), ("inductor", "L"), ("led", "D"), ("diode", "D"),
            ("crystal", "Y"), ("oscillator", "Y"), ("connector", "J"), ("button_switch", "SW"), ("switch", "SW"),
            ("fuse", "F"), ("testpoint", "TP"), ("mountinghole", "H"), ("fiducial", "FID"), ("jumper", "JP"),
            ("relay", "K"), ("transformer", "T"), ("buzzer", "BZ"), ("battery", "BT"), ("ferrite", "FB"),
        ]
        return table.first { lib.hasPrefix($0.0) }?.1 ?? "U"
    }

    /// Schematic pins for a library part: the symbol's pins when one was
    /// given and found, otherwise one pin per pad number in two columns.
    static func libraryPins(pads: [ECObject], symbol: String) -> [ECObject] {
        if !symbol.isEmpty, let obj = try? PcbFFI.symbolPins(symbol) {
            let pins = ecRows(obj["pins"]).map { pin -> ECObject in
                var pin = pin; let p = ecPoint(pin["position"]); pin["position"] = ["x": p.x, "y": -p.y]; return pin
            }
            if !pins.isEmpty { return pins }
        }
        var numbers: [String] = []
        for pad in pads { if let n = pad["number"] as? String, !n.isEmpty, !numbers.contains(n) { numbers.append(n) } }
        let half = (numbers.count + 1) / 2, pitch = 2.54
        return numbers.enumerated().map { i, n in
            let left = i < half, row = left ? i : i - half
            return ["number": n, "name": n, "pin_type": "Passive",
                    "position": ["x": left ? -7.62 : 7.62, "y": (Double(row) - Double(half - 1) / 2) * pitch]]
        }
    }

    func place(_ model: EditorModel, at point: CGPoint) {
        if let id = libraryPick { placeLibrary(model, id: id, at: point); return }
        let prefix = componentKind == "Resistor" ? "R" : componentKind == "Capacitor" ? "C" : componentKind == "Voltage source" ? "V" : "J"
        let existing = ecRows(board(model)["footprints"]).compactMap { $0["ref"] as? String } + ecRows(schematic(model)["components"]).compactMap { $0["ref"] as? String }
        var index = 1; while existing.contains("\(prefix)\(index)") { index += 1 }
        let undoBefore = model.undoStack
        let before = model.documentJSON.flatMap { DocEdit.serialize($0) }
        let ref = "\(prefix)\(index)", point = snapped(point)
        let pads: [ECObject] = [-2.0, 2.0].enumerated().map { i, x in
            ["number": "\(i + 1)", "padType": "SMD", "shape": ["type": "Rect", "width": 1.5, "height": 2.0], "position": ["x": x, "y": 0], "layers": ["FCu"]]
        }
        let value = componentKind == "Resistor" ? "10k" : componentKind == "Capacitor" ? "100nF" : componentKind == "Voltage source" ? "5" : "2-pin"
        let fp: ECObject = ["ref": ref, "value": value, "footprintName": "vcad:Native_2Pad", "position": ecJSON(point), "rotation": 0, "front": true, "pads": pads, "graphics": [ECObject]()]
        mutateBoard(model) { b in var f = ecRows(b["footprints"]); f.append(fp); b["footprints"] = f }
        // Add schematic and board as one undoable placement.
        model.editElectronics { doc in
            var sch = doc["schematic"] as? ECObject ?? [:], components = ecRows(sch["components"])
            let pins: [ECObject] = [-2.0, 2.0].enumerated().map { i, x in ["number": "\(i + 1)", "name": "\(i + 1)", "pin_type": "Passive", "position": ["x": x, "y": 0]] }
            components.append(["ref": ref, "value": value, "footprintId": "vcad:Native_2Pad", "position": ecJSON(point), "pins": pins, "pads": pads])
            sch["components"] = components; sch["wires"] = sch["wires"] ?? [ECObject](); sch["junctions"] = sch["junctions"] ?? [ECObject](); sch["labels"] = sch["labels"] ?? [ECObject](); doc["schematic"] = sch
        }
        if let before { model.undoStack = Array((undoBefore + [UndoEntry(data: before, name: "Place Component")]).suffix(64)) }
        selectedRef = ref; tool = .select
    }
    /// Place a KiCad library footprint plus a matching schematic component,
    /// as one undoable step.
    func placeLibrary(_ model: EditorModel, id: String, at point: CGPoint) {
        let loaded: PcbFFI.Obj
        do { loaded = try PcbFFI.footprintLoad(id) } catch { message = "\(error)"; return }
        let prefix = Self.refPrefix(forFootprint: id)
        let existing = ecRows(board(model)["footprints"]).compactMap { $0["ref"] as? String } + ecRows(schematic(model)["components"]).compactMap { $0["ref"] as? String }
        var index = 1; while existing.contains("\(prefix)\(index)") { index += 1 }
        let undoBefore = model.undoStack
        let before = model.documentJSON.flatMap { DocEdit.serialize($0) }
        let ref = "\(prefix)\(index)", point = snapped(point)
        let value = id.split(separator: ":").last.map(String.init) ?? id
        var fp = loaded
        fp["ref"] = ref; fp["value"] = value; fp["position"] = ecJSON(point); fp["rotation"] = 0; fp["front"] = true
        let pads = ecRows(fp["pads"])
        let pins = Self.libraryPins(pads: pads, symbol: librarySymbol.trimmingCharacters(in: .whitespaces))
        mutateBoard(model) { b in var f = ecRows(b["footprints"]); f.append(fp); b["footprints"] = f }
        model.editElectronics { doc in
            var sch = doc["schematic"] as? ECObject ?? [:], components = ecRows(sch["components"])
            var component: ECObject = ["ref": ref, "value": value, "footprintId": id, "position": ecJSON(point), "rotation": 0, "pins": pins]
            if !librarySymbol.isEmpty { component["symbolId"] = librarySymbol }
            components.append(component)
            sch["components"] = components; sch["wires"] = sch["wires"] ?? [ECObject](); sch["junctions"] = sch["junctions"] ?? [ECObject](); sch["labels"] = sch["labels"] ?? [ECObject](); doc["schematic"] = sch
        }
        if let before { model.undoStack = Array((undoBefore + [UndoEntry(data: before, name: "Place \(ref)")]).suffix(64)) }
        selectedRef = ref; message = "Placed \(ref) · \(id) · \(pads.count) pads"
        // Stay armed so the same part can be dropped again.
    }
    func editComponent(_ model: EditorModel, key: String, value: Any) {
        guard let ref = selectedRef else { return }
        if key == "value" {
            let undoBefore = model.undoStack
            let before = model.documentJSON.flatMap { DocEdit.serialize($0) }
            mutateBoard(model) { b in
                var rows = ecRows(b["footprints"])
                if let i = rows.firstIndex(where: { $0["ref"] as? String == ref }) { rows[i][key] = value }
                b["footprints"] = rows
            }
            model.editElectronics { doc in
                var sch = doc["schematic"] as? ECObject ?? [:], rows = ecRows(sch["components"])
                if let i = rows.firstIndex(where: { $0["ref"] as? String == ref }) { rows[i][key] = value }
                sch["components"] = rows; doc["schematic"] = sch
            }
            if let before { model.undoStack = Array((undoBefore + [UndoEntry(data: before, name: "Change Value")]).suffix(64)) }
            return
        }
        if view == .schematic {
            model.editElectronics { doc in
                var sch = doc["schematic"] as? ECObject ?? [:], rows = ecRows(sch["components"])
                if let i = rows.firstIndex(where: { $0["ref"] as? String == ref }) { rows[i][key] = value }
                sch["components"] = rows; doc["schematic"] = sch
            }
        } else {
            mutateBoard(model) { b in var rows = ecRows(b["footprints"]); if let i = rows.firstIndex(where: { $0["ref"] as? String == ref }) { rows[i][key] = value }; b["footprints"] = rows }
        }
    }
    func addTrace(_ model: EditorModel, to point: CGPoint, snapToGrid: Bool = true) {
        guard !activeNet.isEmpty, ecRows(board(model)["nets"]).contains(where: { $0["id"] as? String == activeNet }), (0.1...5).contains(traceWidth) else { message = "Choose a net and a trace width between 0.1 and 5 mm."; return }
        let end = snapToGrid ? snapped(point) : point
        guard let start = routeStart else { routeStart = end; return }
        guard start != end else { return }
        mutateBoard(model) { b in var traces = ecRows(b["traces"]); traces.append(["start": ecJSON(start), "end": ecJSON(end), "width": traceWidth, "layer": activeLayer, "net": activeNet, "source": "manual"]); b["traces"] = traces }
        routeStart = end
    }
    func addVia(_ model: EditorModel, at p: CGPoint) {
        guard !activeNet.isEmpty else { message = "Choose a net before placing a via."; return }
        mutateBoard(model) { b in var vias = ecRows(b["vias"]); vias.append(["position": ecJSON(snapped(p)), "diameter": 0.6, "drill": 0.3, "startLayer": "FCu", "endLayer": "BCu", "net": activeNet, "source": "manual"]); b["vias"] = vias }
    }
    func connect(_ model: EditorModel, pin: String) {
        guard let start = pendingPin else { pendingPin = pin; return }
        guard start != pin else { return }
        let undoBefore = model.undoStack
        let before = model.documentJSON.flatMap { DocEdit.serialize($0) }
        var nets = schematic(model)["nets"] as? [String: [String]] ?? [:]
        let matching = nets.keys.filter { nets[$0]!.contains(start) || nets[$0]!.contains(pin) }
        var next = 1
        while nets["N\(next)"] != nil { next += 1 }
        let name = matching.sorted().first ?? "N\(next)"
        var refs = Set([start, pin]); for key in matching { refs.formUnion(nets.removeValue(forKey: key) ?? []) }; nets[name] = refs.sorted()
        model.editElectronics { doc in var sch = doc["schematic"] as? ECObject ?? [:]; sch["nets"] = nets; doc["schematic"] = sch }
        // Net assignment updates are committed with the schematic by syncBoardNets.
        syncBoardNets(model, nets: nets, merged: matching, target: name)
        if let before { model.undoStack = Array((undoBefore + [UndoEntry(data: before, name: "Connect Pins")]).suffix(64)) }
        pendingPin = nil; activeNet = name
    }
    private func syncBoardNets(_ model: EditorModel, nets: [String: [String]], merged: [String], target: String) {
        mutateBoard(model) { b in
            var rows = ecRows(b["nets"]).filter { !merged.contains($0["id"] as? String ?? "") && $0["id"] as? String != target }
            rows.append(["id": target, "name": target]); b["nets"] = rows
            var footprints = ecRows(b["footprints"])
            for i in footprints.indices {
                var pads = ecRows(footprints[i]["pads"])
                for j in pads.indices {
                    let ref = "\(footprints[i]["ref"] as? String ?? "").\(pads[j]["number"] as? String ?? "")"
                    if let net = nets.first(where: { $0.value.contains(ref) }) { pads[j]["net"] = net.key }
                }
                footprints[i]["pads"] = pads
            }
            b["footprints"] = footprints
            for key in ["traces", "vias", "traceArcs", "zones"] {
                if b[key] != nil { b[key] = ecRows(b[key]).map { row in var row = row; if merged.contains(row["net"] as? String ?? "") { row["net"] = target }; return row } }
            }
        }
    }
    func removeSelection(_ model: EditorModel) {
        if let i = selectedTrace {
            mutateBoard(model) { b in var rows = ecRows(b["traces"]); if rows.indices.contains(i) { rows.remove(at: i) }; b["traces"] = rows }; selectedTrace = nil
        } else if let i = selectedVia {
            mutateBoard(model) { b in var rows = ecRows(b["vias"]); if rows.indices.contains(i) { rows.remove(at: i) }; b["vias"] = rows }; selectedVia = nil
        }
    }
    func check(_ model: EditorModel) {
        issues = []
        let b = board(model), footprints = ecRows(b["footprints"]), nets = ecRows(b["nets"]).compactMap { $0["id"] as? String }
        var seen = Set<String>()
        for f in footprints {
            let ref = f["ref"] as? String ?? "?"
            if !seen.insert(ref).inserted { issues.append("Duplicate reference \(ref)") }
            for pad in ecRows(f["pads"]) where (pad["net"] as? String ?? "").isEmpty { issues.append("\(ref).\(pad["number"] as? String ?? "?") has no net") }
        }
        for (i, trace) in ecRows(b["traces"]).enumerated() {
            if !nets.contains(trace["net"] as? String ?? "") { issues.append("Trace \(i + 1) references an unknown net") }
            if ecNumber(trace["width"]) < 0.1 { issues.append("Trace \(i + 1) is narrower than 0.1 mm") }
        }
        checking = true
    }
}
