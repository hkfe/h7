-- Luau definitions of h7.http (Task 12). Format: type declarations above the next line, members of
-- the global h7 table below it, one per line as `dotted.path: Type`. See the M10 plan, "Shared contracts".
export type HttpRequest = {
    method: string?,
    url: string,
    headers: { [string]: string }?,
    body: string?,
    timeout: number?, -- milliseconds, 1 to 120000 (default 30000)
}
export type HttpResponse = {
    status: number,
    headers: { [string]: string },
    body: string,
    url: string,
}
--- members
http.request: (request: HttpRequest) -> HttpResponse
