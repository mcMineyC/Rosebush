// For pages that Rosebush opens for a phone. docs/apps.md explains them.
const Rosebush = {
  // Any JSON. Returns what the app answers, and throws an Error with its words if it refuses.
  send: (data) => Rosebush.post("send", JSON.stringify(data)),
  // A File, such as input.files[0].
  sendFile: (file) => Rosebush.post("file?name=" + encodeURIComponent(file.name), file),
  async post(path, body) {
    let answer;
    try {
      answer = await fetch(path, { method: "POST", body });
    } catch {
      throw new Error("The display did not answer. Scan the code on it again.");
    }
    if (!answer.ok) throw new Error(await answer.text());
    return answer.json();
  },
};
