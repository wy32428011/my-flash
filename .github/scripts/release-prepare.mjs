import { execFileSync } from "node:child_process";
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

const root = process.cwd();
const dryRun = process.argv.includes("--dry-run");

function git(args) {
  return execFileSync("git", args, { cwd: root, encoding: "utf8" }).trim();
}

function readJson(relPath) {
  return JSON.parse(readFileSync(resolve(root, relPath), "utf8"));
}

function bumpPatch(version) {
  const match = /^(\d+)\.(\d+)\.(\d+)$/.exec(version.trim());
  if (!match) {
    throw new Error(`Unsupported semver version: ${version}`);
  }
  const major = Number(match[1]);
  const minor = Number(match[2]);
  const patch = Number(match[3]) + 1;
  return `${major}.${minor}.${patch}`;
}

function updatePackageJson(relPath, nextVersion) {
  const fullPath = resolve(root, relPath);
  const raw = readFileSync(fullPath, "utf8");
  const updated = raw.replace(
    /("version"\s*:\s*")([^"]+)(")/,
    `$1${nextVersion}$3`,
  );
  if (updated === raw) {
    throw new Error(`Failed to update version in ${relPath}`);
  }
  if (!dryRun) {
    writeFileSync(fullPath, updated, "utf8");
  }
}

function updateCargoToml(relPath, nextVersion) {
  const fullPath = resolve(root, relPath);
  const raw = readFileSync(fullPath, "utf8");
  const updated = raw.replace(
    /(\[package\][\s\S]*?^version\s*=\s*")([^"]+)(")/m,
    `$1${nextVersion}$3`,
  );
  if (updated === raw) {
    throw new Error(`Failed to update [package] version in ${relPath}`);
  }
  if (!dryRun) {
    writeFileSync(fullPath, updated, "utf8");
  }
}

function updateCargoLock(relPath, pkgName, nextVersion) {
  const fullPath = resolve(root, relPath);
  const raw = readFileSync(fullPath, "utf8");
  const pattern = new RegExp(
    `(\\[\\[package\\]\\]\\r?\\nname = "${pkgName}"\\r?\\nversion = ")([^"]+)(")`,
  );
  const updated = raw.replace(pattern, `$1${nextVersion}$3`);
  if (updated === raw) {
    throw new Error(`Failed to update ${pkgName} version in ${relPath}`);
  }
  if (!dryRun) {
    writeFileSync(fullPath, updated, "utf8");
  }
}

function getPreviousTag() {
  const tags = git(["tag", "--list", "v*", "--sort=-v:refname"]);
  if (!tags) return "";
  return tags.split(/\r?\n/)[0].trim();
}

function getCommits(prevTag) {
  const range = prevTag ? `${prevTag}..HEAD` : "HEAD";
  const raw = git([
    "log",
    range,
    "--no-merges",
    "--pretty=format:%h%x09%s",
  ]);
  if (!raw) return [];
  return raw
    .split(/\r?\n/)
    .map((line) => {
      const [sha, ...rest] = line.split("\t");
      return { sha: sha.trim(), subject: rest.join("\t").trim() };
    })
    .filter(
      (c) =>
        c.subject &&
        !c.subject.startsWith("chore(release):") &&
        !c.subject.includes("[skip ci]"),
    );
}

function buildReleaseNotes(nextTag, prevTag, commits) {
  const groups = {
    feat: { title: "✨ 新功能", items: [] },
    fix: { title: "🐛 问题修复", items: [] },
    improve: { title: "⚡ 性能与重构", items: [] },
    other: { title: "📝 其他变更", items: [] },
  };

  for (const commit of commits) {
    const line = `- ${commit.subject} (\`${commit.sha}\`)`;
    if (/^feat(\(.+\))?!?:/.test(commit.subject)) {
      groups.feat.items.push(line);
    } else if (/^fix(\(.+\))?!?:/.test(commit.subject)) {
      groups.fix.items.push(line);
    } else if (/^(perf|refactor)(\(.+\))?!?:/.test(commit.subject)) {
      groups.improve.items.push(line);
    } else {
      groups.other.items.push(line);
    }
  }

  const sections = [`## 更新内容 (${nextTag})`];
  let hasItems = false;

  for (const group of Object.values(groups)) {
    if (group.items.length > 0) {
      hasItems = true;
      sections.push(`\n### ${group.title}\n${group.items.join("\n")}`);
    }
  }

  if (!hasItems) {
    sections.push("\n- 常规构建与版本发布");
  }

  const repo = process.env.GITHUB_REPOSITORY;
  if (prevTag && repo) {
    sections.push(
      `\n---\n**完整变更对比**: https://github.com/${repo}/compare/${prevTag}...${nextTag}`,
    );
  }

  return `${sections.join("\n")}\n`;
}

function main() {
  const pkg = readJson("package.json");
  const currentVersion = pkg.version;
  const nextVersion = bumpPatch(currentVersion);
  const nextTag = `v${nextVersion}`;
  const prevTag = getPreviousTag();
  const commits = getCommits(prevTag);
  const notes = buildReleaseNotes(nextTag, prevTag, commits);

  updatePackageJson("package.json", nextVersion);
  updatePackageJson("src-tauri/tauri.conf.json", nextVersion);
  updateCargoToml("src-tauri/Cargo.toml", nextVersion);
  updateCargoLock("src-tauri/Cargo.lock", "my-flash", nextVersion);

  const notesPath = resolve(root, "release-notes.md");
  if (!dryRun) {
    writeFileSync(notesPath, notes, "utf8");
  }

  const githubOutput = process.env.GITHUB_OUTPUT;
  if (githubOutput && !dryRun) {
    appendFileSync(
      githubOutput,
      `version=${nextVersion}\ntag=${nextTag}\nprev_tag=${prevTag}\n`,
      "utf8",
    );
  }

  console.log(
    JSON.stringify(
      { dryRun, currentVersion, nextVersion, nextTag, prevTag, commitCount: commits.length },
      null,
      2,
    ),
  );
  if (dryRun) {
    console.log("\n--- release-notes.md preview ---\n" + notes);
  }
}

main();
