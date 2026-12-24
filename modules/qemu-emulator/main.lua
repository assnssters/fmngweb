-- QEMU Emulator Test Module - main.lua
-- Runs via embedded Lua 5.4 runtime (no JIT)
-- Provides test functions for QEMU emulation control

local winmng = winmng or {}

-- Module state
local state = {
    running = false,
    arch = "x86_64",
    machine = "q35",
    cpu = "host",
    ram = 512,
    vnc_port = 5901,
}

-- Detect available QEMU
function winmng.qemu_detect(args)
    local result = winmng.call_api("/api/modules/qemu/detect", { id = "qemu-emulator" })
    return result
end

-- Start QEMU emulator
function winmng.qemu_start(args)
    state.running = true
    state.arch = args and args.arch or "x86_64"
    state.machine = args and args.machine or "q35"
    state.cpu = args and args.cpu or "host"
    state.ram = args and args.ram or 512

    local result = winmng.call_api("/api/modules/qemu/detect", {
        id = "qemu-emulator",
        arch = state.arch
    })

    return {
        status = "started",
        arch = state.arch,
        machine = state.machine,
        cpu = state.cpu,
        ram = state.ram,
        vnc_port = state.vnc_port
    }
end

-- Stop QEMU emulator
function winmng.qemu_stop(args)
    state.running = false
    return { status = "stopped" }
end

-- Get QEMU status
function winmng.qemu_status(args)
    return {
        running = state.running,
        arch = state.arch,
        machine = state.machine,
        cpu = state.cpu,
        ram = state.ram,
        vnc_port = state.vnc_port
    }
end

-- Open file manager to select disk image
function winmng.qemu_select_disk(args)
    local result = winmng.call_api("/api/modules/files/list", {
        id = "qemu-emulator",
        path = args and args.path or "/"
    })
    return result
end

-- Open terminal for QEMU console
function winmng.qemu_terminal(args)
    local result = winmng.open_terminal("qemu-system-" .. state.arch .. " -machine " .. state.machine .. " -cpu " .. state.cpu .. " -m " .. state.ram)
    return result
end

-- Main entry point
function main(args)
    return {
        status = "ok",
        module = "qemu-emulator",
        version = "1.0.0",
        runtime = "lua",
        functions = {
            "qemu_detect",
            "qemu_start",
            "qemu_stop",
            "qemu_status",
            "qemu_select_disk",
            "qemu_terminal"
        }
    }
end
