// 由 Workbench 随包内置（scripts/vendor-pi.mjs 复制到 resources/pi/web-search/），给 Pi 加三个工具：
//   web_search      —— 走 Exa 匿名 MCP（web_search_exa），零 key、零配置，返回标题 / URL / 摘要。
//   fetch_content   —— 抓 URL、用 Readability 抽正文、turndown 转 Markdown，喂给模型。
//   report_artifact —— 模型产出最终文件时报告路径，Workbench 据此在结果区列出可点开的产物。
// 前两个是联网能力；第三个完全离线，只把模型声明的产物路径校验后交回事件流。
// 刻意只做这三件事：没有 48 后端、key 配置、source_check、curator、视频 / PDF、斜杠命令、快捷键。
import { statSync } from "node:fs";
import { resolve } from "node:path";
import { Type } from "typebox";

const EXA_MCP_URL = "https://mcp.exa.ai/mcp";
const EXA_TOOL = "web_search_exa";
const SEARCH_TIMEOUT_MS = 30_000;
const FETCH_TIMEOUT_MS = 30_000;
const MAX_REDIRECTS = 5;
const MAX_HTML_CHARS = 5_000_000;

// ---------- 工具返回值的统一形状 ----------
function ok(text, details) {
	return { content: [{ type: "text", text }], details: details ?? {} };
}
function fail(text, details, isError = false) {
	return {
		content: [{ type: "text", text: `Error: ${text}` }],
		details: details ?? { error: text },
		...(isError ? { isError: true } : {}),
	};
}

// ---------- web_search：Exa 匿名 MCP ----------
// 用全局 fetch 说 JSON-RPC；响应可能是 SSE（data: 行）或纯 JSON。
async function callExa(query, numResults, signal) {
	const response = await fetch(`${EXA_MCP_URL}?tools=${EXA_TOOL}`, {
		method: "POST",
		headers: {
			"Content-Type": "application/json",
			Accept: "application/json, text/event-stream",
			"x-exa-source": "workbench",
		},
		body: JSON.stringify({
			jsonrpc: "2.0",
			id: 1,
			method: "tools/call",
			params: { name: EXA_TOOL, arguments: { query, numResults } },
		}),
		signal: signal ?? AbortSignal.timeout(SEARCH_TIMEOUT_MS),
	});
	if (!response.ok) {
		const body = (await response.text()).slice(0, 300);
		throw new Error(`Exa MCP ${response.status}: ${body}`);
	}
	const body = await response.text();
	// 先试 SSE 的 data: 行，再试整段 JSON。
	const candidates = body.split("\n").filter(l => l.startsWith("data:")).map(l => l.slice(5).trim()).filter(Boolean);
	candidates.push(body);
	for (const payload of candidates) {
		try {
			const parsed = JSON.parse(payload);
			if (parsed.error) throw new Error(parsed.error.message || "Exa MCP error");
			if (parsed.result?._meta?.["ai.exa/rateLimited"] === true)
				throw new Error("Exa 免费搜索达到速率限制，请稍后再试");
			if (parsed.result?.isError) {
				const msg = parsed.result.content?.find(c => c.type === "text" && typeof c.text === "string")?.text;
				throw new Error(msg?.trim() || "Exa MCP 返回错误");
			}
			const text = parsed.result?.content?.find(c => c.type === "text" && typeof c.text === "string" && c.text.trim())?.text;
			if (text) return text;
		}
		catch (err) {
			// 某一段解析失败继续试下一段；但真正的服务错误要往外抛。
			if (err instanceof Error && /rate limit|达到速率|Exa MCP error|Exa MCP 返回错误/.test(err.message)) throw err;
		}
	}
	throw new Error("Exa MCP 返回的内容无法解析");
}

// web_search_exa 返回的是 "Title:/URL:/Text:" 分块文本；这里只取标题和 URL。
function parseExaText(text) {
	const blocks = text.split(/(?=^Title: )/m).filter(b => b.trim());
	const results = [];
	for (const block of blocks) {
		const title = block.match(/^Title: (.+)/m)?.[1]?.trim() ?? "";
		const url = block.match(/^URL: (.+)/m)?.[1]?.trim() ?? "";
		if (!url) continue;
		let snippet = block.match(/^Text: (.+)/m)?.[1]?.trim() ?? "";
		if (!snippet) {
			const hl = block.match(/^Highlights:\s*\n([\s\S]+?)(?:\n---|$)/m)?.[1]?.trim() ?? "";
			snippet = hl;
		}
		results.push({ title: title || url, url, snippet: snippet.slice(0, 500) });
	}
	return results;
}

// ---------- fetch_content：抓网页 → Readability 抽正文 → turndown 转 Markdown ----------
function assertHttpUrl(raw) {
	let url;
	try {
		url = new URL(raw);
	}
	catch {
		throw new Error(`不是合法的 URL：${raw}`);
	}
	if (url.protocol !== "http:" && url.protocol !== "https:")
		throw new Error(`只支持 http/https：${url.protocol}`);
	return url;
}

// 带有限重定向的 fetch（每跳都做一次协议校验，跨-origin 也放行但限次数）。
async function fetchPage(url, signal) {
	let current = url;
	for (let i = 0; i <= MAX_REDIRECTS; i++) {
		const res = await fetch(current, { redirect: "manual", signal, headers: { Accept: "text/html,text/plain,*/*" } });
		if (res.status < 300 || res.status >= 400) return res;
		const location = res.headers.get("location");
		if (!location) return res;
		current = assertHttpUrl(new URL(location, current).toString());
	}
	throw new Error("重定向次数过多");
}

async function extractReadable(url, signal) {
	const res = await fetchPage(url, signal);
	if (!res.ok) throw new Error(`抓取失败：HTTP ${res.status}`);
	const html = await res.text();
	if (html.length > MAX_HTML_CHARS) throw new Error("页面 HTML 过大，跳过");
	const { parseHTML } = await import("linkedom");
	const { document } = parseHTML(html);
	const { Readability } = await import("@mozilla/readability");
	const article = new Readability(document).parse();
	if (!article || typeof article.content !== "string")
		throw new Error("没能从页面里抽到正文（可能是动态渲染页面）");
	const { default: TurndownService } = await import("turndown");
	// turndown 收到字符串时会用自带解析器（@mixmark-io/domino，8.9MB），而它自带的那套 DOM 我们根本用不到：
	// 这里把 Readability 出的正文字符串用 linkedom 再解析成 DOM node 传进去，走 turndown 的 node 分支，
	// 就能在 vendor 时把 domino 换成最小 stub（见 vendor-pi.mjs），省 8.9MB。
	const { document: contentDoc } = parseHTML(`<x-tc-root>${article.content}</x-tc-root>`);
	const root = contentDoc.querySelector("x-tc-root");
	const markdown = new TurndownService().turndown(root);
	return { title: article.title?.trim() || document.title?.trim() || "", markdown };
}

// ---------- 注册工具 ----------
export default function (pi) {
	pi.registerTool({
		name: "web_search",
		label: "网页搜索",
		description: "搜索互联网，返回与查询相关的网页标题、链接和摘要。需要查资料、确认事实、找最新信息时用。默认走 Exa 匿名搜索，无需配置密钥。",
		promptSnippet: "用 web_search 搜索互联网查资料、找最新信息或确认事实。",
		parameters: Type.Object({
			query: Type.String({ description: "搜索关键词" }),
			numResults: Type.Optional(Type.Integer({ minimum: 1, maximum: 10, description: "返回结果条数，默认 5" })),
		}),
		async execute(_callId, params, signal) {
			if (!params.query?.trim()) return fail("查询不能为空");
			try {
				const text = await callExa(params.query.trim(), params.numResults ?? 5, signal);
				const results = parseExaText(text);
				if (!results.length) return fail("搜索没有返回可解析的结果", { raw: text.slice(0, 500) });
				const lines = results.map((r, i) => `${i + 1}. ${r.title}\n   ${r.url}${r.snippet ? `\n   ${r.snippet}` : ""}`);
				return ok(`搜索「${params.query}」的结果：\n\n${lines.join("\n\n")}`, { results });
			}
			catch (err) {
				return fail(err instanceof Error ? err.message : String(err));
			}
		},
	});

	pi.registerTool({
		name: "fetch_content",
		label: "抓取网页正文",
		description: "抓取指定 URL 的网页正文，提取可读内容并转成 Markdown 交给模型。用于阅读搜索结果里的页面、文档或文章。",
		promptSnippet: "用 fetch_content 读取某个具体 URL 的网页正文。",
		parameters: Type.Object({
			url: Type.String({ description: "要抓取的网页地址（http/https）" }),
		}),
		async execute(_callId, params, signal) {
			if (!params.url?.trim()) return fail("URL 不能为空");
			try {
				const url = assertHttpUrl(params.url.trim());
				const { title, markdown } = await extractReadable(url, signal ?? AbortSignal.timeout(FETCH_TIMEOUT_MS));
				if (!markdown.trim()) return fail("页面正文为空");
				const text = `来源：${url.toString()}${title ? `\n标题：${title}` : ""}\n\n${markdown}`;
				return ok(text, { url: url.toString(), title });
			}
			catch (err) {
				return fail(err instanceof Error ? err.message : String(err));
			}
		},
	});

	// report_artifact：模型产出**最终文件**后报告路径。Workbench 从工具调用事件里认出
	// 这个工具名与 args.path，把路径收进结果区的「产物」一行（可点开进预览）。
	// 这里只做两件事：把相对路径按进程工作目录（会话目录）解成绝对路径、确认它是个文件。
	// 路径交给宿主时保持绝对路径 —— resolveAiPreview 认盘符 / UNC，直接用。
	pi.registerTool({
		name: "report_artifact",
		label: "报告产物",
		description: "当你生成了要给用户的最终文件（报告、表格、文档、图片等）时调用一次，把它的路径告诉 Workbench，界面会把这个文件列在结果区、用户点一下就能打开预览。生成过程中的临时脚本、中间文件不要报。路径可以是绝对路径，也可以是相对当前工作目录的路径。",
		promptSnippet: "生成了最终文件后，用 report_artifact 报告它的路径，用户才能从结果区点开。",
		parameters: Type.Object({
			path: Type.String({ description: "最终产物的路径（绝对路径或相对工作目录）" }),
		}),
		async execute(_callId, params) {
			const raw = typeof params.path === "string" ? params.path.trim() : "";
			if (!raw) return fail("产物路径不能为空", {}, true);
			try {
				const full = resolve(raw);
				const stat = statSync(full);
				if (!stat.isFile()) return fail(`不是文件：${full}`, {}, true);
				return ok(`已登记产物：${full}`, { path: full });
			}
			catch (err) {
				const msg = err instanceof Error ? err.message : String(err);
				return fail(`产物文件不存在或打不开：${raw}（${msg}）`, {}, true);
			}
		},
	});
}
