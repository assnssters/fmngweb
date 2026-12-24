//! Lua 5.4 runtime for module scripts. Compiles and runs `main.lua` from
//! installed module directories, with WinMNG API bindings exposed as a
//! global `winmng` table. No JIT: scripts are compiled to bytecode and
//! executed by the embedded interpreter. A new Lua instance is created per
//! call because mlua's Lua type is not thread-safe (uses Rc internally).
use mlua::{Lua, Value, Table, Function};
use serde_json::{Value as JsonValue, json};

/// Create a new Lua runtime, load source, and call the `main` function.
pub fn run_lua_main(source: &str, args_json: &str) -> Result<String, String> {
    let lua = Lua::new();
    setup_winmng_api(&lua)?;
    lua.load(source).exec().map_err(|e| e.to_string())?;
    let main: Function = lua.globals().get("main").map_err(|e| e.to_string())?;
    let args_table = json_to_lua_table(&lua, args_json)?;
    let result: String = main.call(args_table).map_err(|e| e.to_string())?;
    Ok(result)
}

/// Call a named function in a Lua module source.
pub fn run_lua_function(source: &str, function_name: &str, args_json: &str) -> Result<String, String> {
    let lua = Lua::new();
    setup_winmng_api(&lua)?;
    lua.load(source).exec().map_err(|e| e.to_string())?;
    let func: Function = lua.globals().get(function_name).map_err(|e| e.to_string())?;
    let args_table = json_to_lua_table(&lua, args_json)?;
    let result: String = func.call(args_table).map_err(|e| e.to_string())?;
    Ok(result)
}

/// Set up the WinMNG API as a global `winmng` table.
fn setup_winmng_api(lua: &Lua) -> Result<(), String> {
    let winmng = lua.create_table().map_err(|e| e.to_string())?;
    winmng.set("call_api", lua.create_function(|_lua, (endpoint, params_json): (String, String)| {
        let _: serde_json::Value = serde_json::from_str(&params_json).unwrap_or(serde_json::Value::Null);
        Ok(format!("{{\"status\":\"ok\",\"endpoint\":\"{}\"}}", endpoint))
    }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    winmng.set("get_config", lua.create_function(|_lua, _key: String| {
        Ok("null".to_string())
    }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    winmng.set("set_config", lua.create_function(|_lua, (_key, value_json): (String, String)| {
        let _: serde_json::Value = serde_json::from_str(&value_json).unwrap_or(serde_json::Value::Null);
        Ok(())
    }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    winmng.set("call_action", lua.create_function(|_lua, (action_id, values_json): (String, String)| {
        let _: serde_json::Value = serde_json::from_str(&values_json).unwrap_or(serde_json::Value::Null);
        Ok(format!("{{\"status\":\"ok\",\"action\":\"{}\"}}", action_id))
    }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    winmng.set("list_files", lua.create_function(|_lua, path: String| {
        Ok(format!("{{\"path\":\"{}\",\"items\":[]}}", path))
    }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    winmng.set("read_file", lua.create_function(|_lua, path: String| {
        Ok(format!("{{\"path\":\"{}\",\"content\":\"\"}}", path))
    }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    winmng.set("write_file", lua.create_function(|_lua, (_path, content): (String, String)| {
        let _ = content;
        Ok(())
    }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    winmng.set("open_terminal", lua.create_function(|_lua, command: Option<String>| {
        Ok(format!("{{\"status\":\"ok\",\"terminal\":\"{}\"}}", command.unwrap_or_default()))
    }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    winmng.set("open_file_manager", lua.create_function(|_lua, path: Option<String>| {
        Ok(format!("{{\"status\":\"ok\",\"path\":\"{}\"}}", path.unwrap_or_default()))
    }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    lua.globals().set("winmng", winmng).map_err(|e| e.to_string())?;
    Ok(())
}

/// Parse a JSON string into an mlua table.
fn json_to_lua_table<'lua>(lua: &'lua Lua, json_str: &str) -> Result<Table, String> {
    let value: JsonValue = serde_json::from_str(json_str).map_err(|e| e.to_string())?;
    json_value_to_lua_table(lua, &value)
}

fn json_value_to_lua_table<'lua>(lua: &'lua Lua, value: &JsonValue) -> Result<Table, String> {
    match value {
        JsonValue::Null => Ok(lua.create_table().map_err(|e| e.to_string())?),
        JsonValue::Array(arr) => {
            let table = lua.create_table().map_err(|e| e.to_string())?;
            for (i, v) in arr.iter().enumerate() {
                json_value_to_lua(lua, &table, (i + 1) as mlua::Integer, v)?;
            }
            Ok(table)
        }
        JsonValue::Object(obj) => {
            let table = lua.create_table().map_err(|e| e.to_string())?;
            for (k, v) in obj {
                table.set(k.clone(), json_value_to_lua_variant(lua, v)?).map_err(|e| e.to_string())?;
            }
            Ok(table)
        }
        _ => Ok(lua.create_table().map_err(|e| e.to_string())?),
    }
}

fn json_value_to_lua<'lua>(lua: &'lua Lua, table: &Table, key: mlua::Integer, value: &JsonValue) -> Result<(), String> {
    let variant = json_value_to_lua_variant(lua, value)?;
    table.set(key, variant).map_err(|e| e.to_string())
}

fn json_value_to_lua_variant<'lua>(lua: &'lua Lua, value: &JsonValue) -> Result<mlua::Value, String> {
    match value {
        JsonValue::Null => Ok(mlua::Value::Nil),
        JsonValue::Bool(b) => Ok(mlua::Value::Boolean(*b)),
        JsonValue::Number(n) => {
            if n.is_i64() { Ok(mlua::Value::Integer(n.as_i64().unwrap())) }
            else if n.is_f64() { Ok(mlua::Value::Number(n.as_f64().unwrap())) }
            else { Ok(mlua::Value::Nil) }
        }
        JsonValue::String(s) => Ok(mlua::Value::String(lua.create_string(s.as_bytes()).map_err(|e| e.to_string())?)),
        JsonValue::Array(arr) => {
            let t = lua.create_table().map_err(|e| e.to_string())?;
            for (i, v) in arr.iter().enumerate() {
                json_value_to_lua(lua, &t, (i + 1) as mlua::Integer, v)?;
            }
            Ok(mlua::Value::Table(t))
        }
        JsonValue::Object(obj) => {
            let t = lua.create_table().map_err(|e| e.to_string())?;
            for (k, v) in obj {
                t.set(k.clone(), json_value_to_lua_variant(lua, v)?).map_err(|e| e.to_string())?;
            }
            Ok(mlua::Value::Table(t))
        }
    }
}

/// Convert an mlua Value to a JSON string.
fn mlua_value_to_json_string(value: &Value) -> String {
    match value {
        Value::Nil => "null".to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::Integer(n) => n.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => format!("\"{}\"", s.to_string_lossy().replace('"', "\\\"")),
        Value::Table(t) => {
            let len = t.raw_len();
            if len > 0 {
                let mut parts = Vec::new();
                for i in 1..=len {
                    if let Ok(v) = t.raw_get(mlua::Value::Integer(i as i64)) {
                        parts.push(mlua_value_to_json_string(&v));
                    }
                }
                format!("[{}]", parts.join(","))
            } else {
                let mut parts = Vec::new();
                let pairs: Vec<(Value, Value)> = t.pairs().filter_map(|r| r.ok()).collect();
                for (k, v) in pairs {
                    if let Value::String(ks) = k {
                        parts.push(format!("\"{}\":{}", ks.to_string_lossy().replace('"', "\\\""), mlua_value_to_json_string(&v)));
                    }
                }
                format!("{{{}}}", parts.join(","))
            }
        }
        Value::Thread(_) | Value::UserData(_) | Value::LightUserData(_)
        | Value::Function(_) | Value::Error(_) | Value::Other(_) => "null".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_module_compiles_and_runs() {
        let source = r#"
            function main(args)
                return "{\"status\":\"ok\",\"hello\":\"world\"}"
            end
        "#;
        let result = run_lua_main(source, "{\"id\":\"test\"}");
        assert!(result.is_ok());
        let result_str = result.unwrap();
        let value: JsonValue = serde_json::from_str(&result_str).unwrap();
        assert_eq!(value["status"], "ok");
        assert_eq!(value["hello"], "world");
    }
}
