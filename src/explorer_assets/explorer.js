    const countdownNode = document.getElementById('countdown');
    let remaining = Number(countdownNode?.dataset.seconds || 0);
    const tick = () => {
        const hours = String(Math.floor(remaining / 3600)).padStart(2, '0');
        const minutes = String(Math.floor((remaining % 3600) / 60)).padStart(2, '0');
        const seconds = String(remaining % 60).padStart(2, '0');
        if (countdownNode) countdownNode.textContent = `${hours}:${minutes}:${seconds}`;
        if (remaining > 0) remaining -= 1;
    };
    tick();
    setInterval(tick, 1000);
