-- Mod de ejemplo (fase 4 de la migración: lserver + lmods).
--
-- Contrato de lmods: el script NO toca el motor. Solo da órdenes:
--
--   host.command(nombre, args...)  encola una orden (Rust la valida y
--                                  ejecuta fuera del VM en el tick)
--   host.query(nombre, args...)    consulta síncrona de solo lectura
--
-- El chunk devuelve una tabla con handlers opcionales de ciclo de vida:
--
--   on_init()            el mod se cargó (o recargó): inicializar
--   on_shutdown()        el mod va a descargarse: limpiar (best effort)
--   on_reload()          hot reload: los scripts fueron reemplazados
--   on_timer(x, y, z)    un node timer disparó en la posición dada
--
-- Demostración (la asiértan los tests full-stack de lserver):
--
--   1. on_init: loguea y programa un node timer de 2 s sobre una posición
--      conocida cerca del spawn.
--   2. on_timer: cuando el timer del mundo dispara (~2 s después del
--      arranque), coloca PIEDRA ("stone", contenido registrado por
--      lworldgen) en esa posición. El servidor aplica el nodo al Map y
--      difunde TOCLIENT_ADDNODE a todos los clientes conectados.
--
-- La posición del marcador es (8, 60, 8): horizontalmente pegada al spawn
-- (bloque (0,3,0)) y en y = 60, siempre AIRE en el modelo de terreno de
-- lworldgen (alturas 24..=56, agua hasta 30), de modo que el ADDNODE del
-- marcador es siempre observable en el cliente (no pisa terreno previo).

local MARKER_X = 8
local MARKER_Y = 60
local MARKER_Z = 8
local TIMER_DELAY = 2.0 -- segundos; corto para demos y tests

return {
    -- El mod se cargó: traza + programa el timer del marcador.
    -- (Los enteros van con `tostring` por el quirk de `..` documentado
    -- abajo, en on_timer.)
    on_init = function()
        host.command("log", "example mod listo; programando timer de "
            .. TIMER_DELAY .. " s en (" .. tostring(MARKER_X) .. ", "
            .. tostring(MARKER_Y) .. ", " .. tostring(MARKER_Z) .. ")")
        host.command("schedule_timer", MARKER_X, MARKER_Y, MARKER_Z, TIMER_DELAY)
    end,

    -- Un node timer disparó en (x, y, z): coloca el marcador.
    --
    -- Nota (quirk de luau-rs 0.739, documentado en el reporte de la fase
    -- 4): el operador `..` rechaza enteros en tiempo de ejecución ("attempt
    -- to concatenate integer with string"; el VM los modela con su propia
    -- etiqueta y la coerción a cadena solo cubre flotantes). `tostring` sí
    -- convierte enteros, así que el log usa `tostring` explícitamente.
    on_timer = function(x, y, z)
        host.command("log", "timer del ejemplo disparado en (" .. tostring(x)
            .. ", " .. tostring(y) .. ", " .. tostring(z)
            .. "); colocando piedra")
        host.command("set_node", x, y, z, "stone")
    end,

    -- Hot reload: los scripts fueron reemplazados (ModRegistry::reload
    -- destruyó la instancia vieja y creó esta; el mundo no se tocó).
    on_reload = function()
        host.command("log", "example mod recargado (hot reload)")
    end,

    -- El servidor se apaga o el mod se descarga: limpiar (best effort;
    -- las órdenes encoladas aquí pueden no drenarse —el hilo muere—).
    on_shutdown = function()
        host.command("log", "example mod descargándose")
    end,
}